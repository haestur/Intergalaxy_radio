//! Hybrid audio output engine: native Desktop `rodio` decoder + authenticated HTTP proxy.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tracing::{debug, warn};
use url::Url;
use uuid::Uuid;

use radio_core::error::PlayerError;
use radio_core::models::StreamPayload;
use radio_core::player::AudioSink;

const MAX_PLAYLIST_BYTES: usize = 4 * 1024 * 1024;
#[cfg(not(target_os = "android"))]
const MAX_NATIVE_AUDIO_BYTES: usize = 24 * 1024 * 1024;
const MAX_ALLOWED_HLS_URLS: usize = 2048;
const MAX_PROXY_TARGETS: usize = 8;

#[derive(Clone)]
enum ProxyTarget {
    Remote {
        url: String,
        headers: HashMap<String, String>,
        fallback_mime: String,
    },
    Buffered {
        bytes: Arc<Vec<u8>>,
        content_type: String,
    },
}

struct ProxyState {
    token: String,
    port: u16,
    http: reqwest::Client,
    stream_http: reqwest::Client,
    targets: RwLock<VecDeque<(u64, ProxyTarget)>>,
    allowed_hls_urls: RwLock<AllowedUrlSet>,
    stream_seq: AtomicU64,
    last_diagnostic: RwLock<Option<String>>,
}

#[derive(Default)]
struct AllowedUrlSet {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl AllowedUrlSet {
    fn insert(&mut self, url: String) {
        if self.set.contains(&url) {
            return;
        }
        if self.order.len() >= MAX_ALLOWED_HLS_URLS {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
        self.order.push_back(url.clone());
        self.set.insert(url);
    }

    fn contains(&self, url: &str) -> bool {
        self.set.contains(url)
    }

    fn clear(&mut self) {
        self.set.clear();
        self.order.clear();
    }
}

#[cfg(not(target_os = "android"))]
mod desktop_rodio {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::Arc;
    use std::time::Duration;

    use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink};
    use tracing::warn;

    enum RodioCmd {
        Load {
            bytes: Vec<u8>,
            volume: f32,
            reply: Sender<Result<(), String>>,
        },
        Pause,
        Resume,
        Seek {
            pos_ms: u64,
            reply: Sender<Result<(), String>>,
        },
        SetVolume(f32),
        Stop,
    }

    pub struct DesktopRodioHandle {
        cmd_tx: Sender<RodioCmd>,
        playing_or_paused: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
        position_ms: Arc<AtomicU64>,
    }

    impl DesktopRodioHandle {
        pub fn spawn() -> Self {
            let (cmd_tx, cmd_rx) = mpsc::channel::<RodioCmd>();
            let playing_or_paused = Arc::new(AtomicBool::new(false));
            let finished = Arc::new(AtomicBool::new(false));
            let position_ms = Arc::new(AtomicU64::new(0));

            let active_clone = Arc::clone(&playing_or_paused);
            let fin_clone = Arc::clone(&finished);
            let pos_clone = Arc::clone(&position_ms);

            let spawn_res = std::thread::Builder::new()
                .name("rodio-audio".to_owned())
                .spawn(move || {
                    run_rodio_loop(cmd_rx, active_clone, fin_clone, pos_clone);
                });
            if let Err(err) = spawn_res {
                warn!("failed to spawn desktop rodio thread: {err}");
            }

            Self {
                cmd_tx,
                playing_or_paused,
                finished,
                position_ms,
            }
        }

        pub fn play_bytes(&self, bytes: Vec<u8>, volume: f32) -> Result<(), String> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.cmd_tx
                .send(RodioCmd::Load {
                    bytes,
                    volume,
                    reply: reply_tx,
                })
                .map_err(|_| "rodio worker channel closed".to_owned())?;
            reply_rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| "rodio worker timed out loading stream".to_owned())?
        }

        pub fn pause(&self) {
            let _ = self.cmd_tx.send(RodioCmd::Pause);
        }

        pub fn resume(&self) {
            let _ = self.cmd_tx.send(RodioCmd::Resume);
        }

        pub fn seek(&self, pos_ms: u64) -> Result<(), String> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.cmd_tx
                .send(RodioCmd::Seek {
                    pos_ms,
                    reply: reply_tx,
                })
                .map_err(|_| "rodio worker channel closed".to_owned())?;
            reply_rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "rodio worker timed out seeking".to_owned())?
        }

        pub fn set_volume(&self, volume: f32) {
            let _ = self
                .cmd_tx
                .send(RodioCmd::SetVolume(volume.clamp(0.0, 1.0)));
        }

        pub fn stop(&self) {
            self.finished.store(false, Ordering::Relaxed);
            self.playing_or_paused.store(false, Ordering::Relaxed);
            let _ = self.cmd_tx.send(RodioCmd::Stop);
        }

        pub fn position_ms(&self) -> Option<u64> {
            if self.playing_or_paused.load(Ordering::Relaxed) {
                Some(self.position_ms.load(Ordering::Relaxed))
            } else {
                None
            }
        }

        pub fn is_finished(&self) -> bool {
            self.finished.swap(false, Ordering::Relaxed)
        }
    }

    fn ensure_output(
        output: &mut Option<(OutputStream, OutputStreamHandle)>,
    ) -> Result<&OutputStreamHandle, String> {
        if output.is_none() {
            match OutputStream::try_default() {
                Ok(out) => {
                    *output = Some(out);
                }
                Err(err) => {
                    let msg = err.to_string();
                    warn!("rodio output stream unavailable: {msg}");
                    return Err(msg);
                }
            }
        }
        output
            .as_ref()
            .map(|(_, handle)| handle)
            .ok_or_else(|| "audio output handle missing".to_owned())
    }

    fn load_sink_with_recovery(
        output: &mut Option<(OutputStream, OutputStreamHandle)>,
        bytes: Vec<u8>,
        volume: f32,
    ) -> Result<Sink, String> {
        let first_attempt = {
            let handle = ensure_output(output)?;
            Sink::try_new(handle).map_err(|err| format!("sink init failed: {err}"))
        };

        let new_sink = match first_attempt {
            Ok(s) => s,
            Err(first_err) => {
                // Re-open default OS output stream once in case audio device was unplugged/changed.
                *output = None;
                let handle = ensure_output(output)?;
                Sink::try_new(handle).map_err(|err| {
                    *output = None;
                    format!("{first_err}; retry: {err}")
                })?
            }
        };

        let decoder = Decoder::new(Cursor::new(bytes))
            .map_err(|err| format!("decoder init failed: {err}"))?;
        new_sink.set_volume(volume.clamp(0.0, 1.0));
        new_sink.append(decoder);
        new_sink.play();
        Ok(new_sink)
    }

    fn run_rodio_loop(
        cmd_rx: mpsc::Receiver<RodioCmd>,
        playing_or_paused: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
        position_ms: Arc<AtomicU64>,
    ) {
        let mut output: Option<(OutputStream, OutputStreamHandle)> =
            match OutputStream::try_default() {
                Ok(out) => Some(out),
                Err(err) => {
                    warn!("rodio output stream initially unavailable: {err}");
                    None
                }
            };
        let mut sink: Option<Sink> = None;

        loop {
            match cmd_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(cmd) => match cmd {
                    RodioCmd::Load {
                        bytes,
                        volume,
                        reply,
                    } => {
                        if let Some(old) = sink.take() {
                            old.stop();
                        }
                        finished.store(false, Ordering::Relaxed);
                        playing_or_paused.store(false, Ordering::Relaxed);
                        position_ms.store(0, Ordering::Relaxed);

                        let res =
                            load_sink_with_recovery(&mut output, bytes, volume).map(|loaded| {
                                sink = Some(loaded);
                                playing_or_paused.store(true, Ordering::Relaxed);
                            });
                        let _ = reply.send(res);
                    }
                    RodioCmd::Pause => {
                        if let Some(active) = &sink {
                            active.pause();
                        }
                    }
                    RodioCmd::Resume => {
                        if let Some(active) = &sink {
                            active.play();
                        }
                    }
                    RodioCmd::Seek { pos_ms, reply } => {
                        let res = if let Some(active) = &sink {
                            active
                                .try_seek(Duration::from_millis(pos_ms))
                                .map_err(|err| format!("seek failed: {err}"))
                        } else {
                            Err("no active native audio sink".to_owned())
                        };
                        if res.is_ok() {
                            position_ms.store(pos_ms, Ordering::Relaxed);
                        }
                        let _ = reply.send(res);
                    }
                    RodioCmd::SetVolume(vol) => {
                        if let Some(active) = &sink {
                            active.set_volume(vol);
                        }
                    }
                    RodioCmd::Stop => {
                        if let Some(old) = sink.take() {
                            old.stop();
                        }
                        playing_or_paused.store(false, Ordering::Relaxed);
                        finished.store(false, Ordering::Relaxed);
                        position_ms.store(0, Ordering::Relaxed);
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }

            if let Some(active) = &sink {
                let elapsed = u64::try_from(active.get_pos().as_millis()).unwrap_or(u64::MAX);
                position_ms.store(elapsed, Ordering::Relaxed);
                if active.empty() && playing_or_paused.load(Ordering::Relaxed) {
                    finished.store(true, Ordering::Relaxed);
                    playing_or_paused.store(false, Ordering::Relaxed);
                }
            }
        }
    }
}

/// Hybrid audio backend combining Desktop `rodio` decoding and an authenticated HTTP proxy.
pub struct HybridAudioSink {
    proxy: Arc<ProxyState>,
    using_native: AtomicBool,
    volume_bits: AtomicU64,
    #[cfg(not(target_os = "android"))]
    rodio: desktop_rodio::DesktopRodioHandle,
}

impl HybridAudioSink {
    /// Binds the ephemeral loopback proxy server on `127.0.0.1:0` and starts Desktop audio.
    pub async fn new() -> Result<Self, PlayerError> {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .read_timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|err| {
                PlayerError::AudioBackend(format!("failed to create audio http client: {err}"))
            })?;
        // Streaming HTTP proxy connections intentionally avoid a short read_timeout
        // because WebView `<audio>` pauses socket reads while buffered ahead.
        let stream_http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|err| {
                PlayerError::AudioBackend(format!("failed to create streaming http client: {err}"))
            })?;

        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|err| {
            PlayerError::AudioBackend(format!("failed to bind audio proxy listener: {err}"))
        })?;
        let port = listener
            .local_addr()
            .map_err(|err| {
                PlayerError::AudioBackend(format!("failed to read audio proxy addr: {err}"))
            })?
            .port();
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());

        let proxy = Arc::new(ProxyState {
            token,
            port,
            http,
            stream_http,
            targets: RwLock::new(VecDeque::with_capacity(MAX_PROXY_TARGETS)),
            allowed_hls_urls: RwLock::new(AllowedUrlSet::default()),
            stream_seq: AtomicU64::new(0),
            last_diagnostic: RwLock::new(None),
        });

        let proxy_clone = Arc::clone(&proxy);
        tokio::spawn(async move {
            run_proxy_accept_loop(listener, proxy_clone).await;
        });

        #[cfg(not(target_os = "android"))]
        let rodio = desktop_rodio::DesktopRodioHandle::spawn();

        Ok(Self {
            proxy,
            using_native: AtomicBool::new(false),
            volume_bits: AtomicU64::new(1.0_f64.to_bits()),
            #[cfg(not(target_os = "android"))]
            rodio,
        })
    }

    /// Returns the most recent non-secret audio sink/proxy diagnostic line, if any.
    pub async fn last_diagnostic(&self) -> Option<String> {
        self.proxy.last_diagnostic.read().await.clone()
    }

    /// Returns the local HTTP URL serving the YouTube IFrame WebPlayback bridge.
    pub fn yt_embed_base_url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/yt-player/{}",
            self.proxy.port, self.proxy.token
        )
    }

    async fn record_diagnostic(&self, note: String) {
        *self.proxy.last_diagnostic.write().await = Some(note);
    }

    fn current_volume(&self) -> f32 {
        (f64::from_bits(self.volume_bits.load(Ordering::Relaxed)) as f32).clamp(0.0, 1.0)
    }

    fn proxy_url_for(&self, seq: u64, is_hls: bool) -> String {
        let suffix = if is_hls { "/index.m3u8" } else { "" };
        format!(
            "http://127.0.0.1:{}/stream/{}/{seq}{suffix}",
            self.proxy.port, self.proxy.token
        )
    }

    async fn push_proxy_target(&self, target: ProxyTarget) -> u64 {
        let seq = self.proxy.stream_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut guard = self.proxy.targets.write().await;
        guard.push_back((seq, target));
        while guard.len() > MAX_PROXY_TARGETS {
            guard.pop_front();
        }
        seq
    }

    #[cfg_attr(not(test), allow(dead_code))]
    async fn set_proxy_target(&self, url: String, headers: HashMap<String, String>) -> u64 {
        self.set_proxy_target_with_mime(url, headers, String::new())
            .await
    }

    async fn set_proxy_target_with_mime(
        &self,
        url: String,
        headers: HashMap<String, String>,
        fallback_mime: String,
    ) -> u64 {
        self.proxy.allowed_hls_urls.write().await.clear();
        self.push_proxy_target(ProxyTarget::Remote {
            url,
            headers,
            fallback_mime,
        })
        .await
    }

    #[cfg(not(target_os = "android"))]
    async fn set_buffered_target(&self, bytes: Arc<Vec<u8>>, content_type: String) -> u64 {
        self.proxy.allowed_hls_urls.write().await.clear();
        self.push_proxy_target(ProxyTarget::Buffered {
            bytes,
            content_type,
        })
        .await
    }

    async fn clear_proxy_target(&self) {
        // Keep recent `seq` slots alive in `targets` so draining `<audio>` sockets never get a spurious 403.
    }

    #[cfg(not(target_os = "android"))]
    async fn fetch_direct_bytes(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
    ) -> Result<Vec<u8>, PlayerError> {
        if url.contains("googlevideo.com/videoplayback") {
            let clen_opt = parse_query_clen(url);
            if clen_opt.is_some_and(|c| c > MAX_NATIVE_AUDIO_BYTES as u64) {
                return Err(PlayerError::AudioBackend(
                    "stream exceeds native in-memory buffer limit".to_owned(),
                ));
            }
            if clen_opt != Some(0) {
                if let Ok(chunked) = self.fetch_googlevideo_chunked(url, headers, clen_opt).await {
                    return Ok(chunked);
                }
            }
        }

        let header_map = build_header_map(headers, None);
        let resp = self
            .proxy
            .http
            .get(url)
            .headers(header_map)
            .send()
            .await
            .map_err(|err| PlayerError::AudioBackend(format!("audio request failed: {err}")))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(PlayerError::AudioBackend(format!(
                "upstream audio endpoint returned HTTP {status}"
            )));
        }
        if resp
            .content_length()
            .is_some_and(|len| len > MAX_NATIVE_AUDIO_BYTES as u64)
        {
            return Err(PlayerError::AudioBackend(
                "stream exceeds native in-memory buffer limit".to_owned(),
            ));
        }
        let bytes = resp.bytes().await.map_err(|err| {
            PlayerError::AudioBackend(format!("failed reading audio body: {err}"))
        })?;
        #[cfg(not(target_os = "android"))]
        if bytes.len() > MAX_NATIVE_AUDIO_BYTES {
            return Err(PlayerError::AudioBackend(
                "stream exceeds native in-memory buffer limit".to_owned(),
            ));
        }
        Ok(bytes.to_vec())
    }

    #[cfg(not(target_os = "android"))]
    async fn fetch_googlevideo_chunked(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        clen_opt: Option<u64>,
    ) -> Result<Vec<u8>, PlayerError> {
        const CHUNK_SIZE: u64 = 512 * 1024;
        let max_bytes = clen_opt
            .unwrap_or(MAX_NATIVE_AUDIO_BYTES as u64)
            .min(MAX_NATIVE_AUDIO_BYTES as u64);
        let cap = usize::try_from(clen_opt.unwrap_or(512 * 1024))
            .unwrap_or(512 * 1024)
            .min(MAX_NATIVE_AUDIO_BYTES);
        let mut out = Vec::with_capacity(cap);
        let mut offset: u64 = 0;

        while offset < max_bytes {
            let end = offset
                .saturating_add(CHUNK_SIZE)
                .saturating_sub(1)
                .min(max_bytes - 1);
            let chunk_url = build_googlevideo_range_url(url, offset, end)
                .map_err(|e| PlayerError::AudioBackend(format!("invalid googlevideo url: {e}")))?;
            let header_map = build_header_map(headers, None);
            let resp = self
                .proxy
                .http
                .get(chunk_url)
                .headers(header_map)
                .send()
                .await
                .map_err(|e| PlayerError::AudioBackend(format!("chunk request failed: {e}")))?;
            let status = resp.status();
            if clen_opt.is_none()
                && !out.is_empty()
                && status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE
            {
                break;
            }
            if !status.is_success() {
                return Err(PlayerError::AudioBackend(format!(
                    "chunk endpoint returned HTTP {status}"
                )));
            }
            let part = resp
                .bytes()
                .await
                .map_err(|e| PlayerError::AudioBackend(format!("chunk read failed: {e}")))?;
            if part.is_empty() {
                break;
            }
            let part_len = part.len() as u64;
            out.extend_from_slice(&part);
            offset = offset.saturating_add(part_len);
            if clen_opt.is_none() && part_len < CHUNK_SIZE {
                break;
            }
        }

        if out.is_empty() {
            return Err(PlayerError::AudioBackend(
                "googlevideo chunked fetch returned 0 bytes".to_owned(),
            ));
        }
        Ok(out)
    }

    #[cfg(not(target_os = "android"))]
    async fn fetch_hls_audio_bytes(
        &self,
        playlist_url: &str,
        headers: &HashMap<String, String>,
    ) -> Result<Vec<u8>, PlayerError> {
        let (media_url, playlist_text) =
            resolve_hls_media_playlist(&self.proxy.http, playlist_url, headers).await?;
        let base_url = Url::parse(&media_url).map_err(|err| {
            PlayerError::AudioBackend(format!("invalid HLS media playlist URL: {err}"))
        })?;

        let mut media_sequence: u64 = 0;
        let mut active_key: Option<HlsAesKey> = None;
        let mut cached_keys: HashMap<String, [u8; 16]> = HashMap::new();
        let mut cached_maps: HashSet<String> = HashSet::new();
        let mut out_audio = Vec::with_capacity(1024 * 1024);
        let mut seg_idx: u64 = 0;

        for raw_line in playlist_text.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(seq_str) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                if let Ok(parsed_seq) = seq_str.trim().parse::<u64>() {
                    media_sequence = parsed_seq;
                }
                continue;
            }
            if line.starts_with("#EXT-X-KEY:") {
                active_key = parse_hls_key_tag(line, &base_url)?;
                continue;
            }
            if let Some(map_rest) = line.strip_prefix("#EXT-X-MAP:") {
                let Some(map_uri) = extract_quoted_attr(map_rest, "URI") else {
                    continue;
                };
                let Ok(map_url) = base_url.join(map_uri) else {
                    continue;
                };
                let map_key = map_url.to_string();
                if cached_maps.insert(map_key.clone()) {
                    let init_bytes =
                        fetch_bytes_checked(&self.proxy.http, &map_key, headers, 4 * 1024 * 1024)
                            .await?;
                    out_audio.extend_from_slice(&init_bytes);
                }
                continue;
            }
            if line.starts_with('#') {
                continue;
            }

            let seg_url = base_url.join(line).map_err(|err| {
                PlayerError::AudioBackend(format!("invalid HLS segment URL: {err}"))
            })?;
            let mut seg_bytes = fetch_bytes_checked(
                &self.proxy.http,
                seg_url.as_str(),
                headers,
                16 * 1024 * 1024,
            )
            .await?;

            if let Some(key_info) = &active_key {
                let key_bytes = if let Some(cached) = cached_keys.get(&key_info.uri) {
                    *cached
                } else {
                    let raw_key =
                        fetch_bytes_checked(&self.proxy.http, &key_info.uri, headers, 1024).await?;
                    if raw_key.len() != 16 {
                        return Err(PlayerError::AudioBackend(format!(
                            "unexpected HLS AES-128 key size: {}",
                            raw_key.len()
                        )));
                    }
                    let mut arr = [0u8; 16];
                    arr.copy_from_slice(&raw_key);
                    cached_keys.insert(key_info.uri.clone(), arr);
                    arr
                };
                let iv = key_info.iv.unwrap_or_else(|| {
                    let mut counter = [0u8; 16];
                    let seq_num = media_sequence.saturating_add(seg_idx);
                    counter[8..16].copy_from_slice(&seq_num.to_be_bytes());
                    counter
                });
                seg_bytes = decrypt_aes128_cbc(&key_bytes, &iv, seg_bytes)?;
            }

            let audio_chunk = if seg_bytes.first() == Some(&0x47) {
                demux_mpeg_ts_audio(&seg_bytes)
            } else {
                seg_bytes
            };
            if out_audio.len().saturating_add(audio_chunk.len()) > MAX_NATIVE_AUDIO_BYTES {
                return Err(PlayerError::AudioBackend(
                    "HLS stream exceeds native in-memory buffer limit".to_owned(),
                ));
            }
            out_audio.extend_from_slice(&audio_chunk);
            seg_idx = seg_idx.saturating_add(1);
        }

        if out_audio.is_empty() {
            return Err(PlayerError::AudioBackend(
                "HLS playlist yielded zero playable audio frames".to_owned(),
            ));
        }
        Ok(out_audio)
    }
}

#[async_trait]
impl AudioSink for HybridAudioSink {
    async fn play_direct(&self, payload: &StreamPayload) -> Result<Option<String>, PlayerError> {
        let StreamPayload::DirectUrl {
            url,
            format,
            bitrate_kbps: _,
            headers,
        } = payload
        else {
            self.stop().await?;
            return Ok(None);
        };

        #[cfg(not(target_os = "android"))]
        self.rodio.stop();

        let is_hls = is_hls_stream(url, format);
        let browser_only = requires_browser_decoder(url, format);
        let host = short_host(url);
        let mut prebuffer_err: Option<String> = None;

        #[cfg(not(target_os = "android"))]
        {
            let mut rodio_err: Option<String> = None;
            let native_bytes = if is_hls {
                match self.fetch_hls_audio_bytes(url, headers).await {
                    Ok(bytes) => Some(bytes),
                    Err(err) => {
                        let msg = err.to_string();
                        if msg.contains("HTTP 401") || msg.contains("HTTP 403") {
                            self.record_diagnostic(format!("fmt={format} host={host} {msg}"))
                                .await;
                            return Err(err);
                        }
                        debug!("hls prebuffer skipped, streaming via proxy: {msg}");
                        prebuffer_err = Some(msg);
                        None
                    }
                }
            } else {
                match self.fetch_direct_bytes(url, headers).await {
                    Ok(bytes) => Some(bytes),
                    Err(err) => {
                        let msg = err.to_string();
                        if msg.contains("HTTP 401") || msg.contains("HTTP 403") {
                            self.record_diagnostic(format!("fmt={format} host={host} {msg}"))
                                .await;
                            return Err(err);
                        }
                        debug!("native prebuffer skipped, streaming via proxy: {msg}");
                        prebuffer_err = Some(msg);
                        None
                    }
                }
            };
            if let Some(bytes) = native_bytes {
                if !browser_only {
                    let volume = self.current_volume();
                    match self.rodio.play_bytes(bytes.clone(), volume) {
                        Ok(()) => {
                            self.clear_proxy_target().await;
                            self.using_native.store(true, Ordering::Relaxed);
                            self.record_diagnostic(format!("mode=rodio fmt={format} host={host}"))
                                .await;
                            return Ok(None);
                        }
                        Err(err) => {
                            debug!(
                                "native rodio playback unavailable, serving buffered proxy: {err}"
                            );
                            rodio_err = Some(err);
                        }
                    }
                }
                self.using_native.store(false, Ordering::Relaxed);
                let mime = infer_audio_mime(url, format);
                let len = bytes.len();
                let seq = self
                    .set_buffered_target(Arc::new(bytes), mime.clone())
                    .await;
                let note = match rodio_err {
                    Some(err) => format!(
                        "mode=buffered fmt={format} mime={mime} bytes={len} host={host} rodio={err}"
                    ),
                    None => {
                        format!("mode=buffered fmt={format} mime={mime} bytes={len} host={host}")
                    }
                };
                self.record_diagnostic(note).await;
                return Ok(Some(self.proxy_url_for(seq, false)));
            }
        }

        #[cfg(target_os = "android")]
        {
            let _ = (browser_only, &prebuffer_err);
            crate::android_media::stop();
            let mime = infer_audio_mime(url, format);
            let seq = self
                .set_proxy_target_with_mime(url.clone(), headers.clone(), mime.clone())
                .await;
            let proxy_url = self.proxy_url_for(seq, is_hls);
            let vol = self.current_volume();
            self.record_diagnostic(format!("mode=android fmt={format} mime={mime} host={host}"))
                .await;
            if crate::android_media::play_url(&proxy_url, vol) {
                self.using_native.store(true, Ordering::Relaxed);
                return Ok(None);
            }
            self.using_native.store(false, Ordering::Relaxed);
            return Ok(Some(proxy_url));
        }

        #[cfg(not(target_os = "android"))]
        {
            self.using_native.store(false, Ordering::Relaxed);
            let mime = infer_audio_mime(url, format);
            let seq = self
                .set_proxy_target_with_mime(url.clone(), headers.clone(), mime.clone())
                .await;
            let note = match prebuffer_err {
                Some(reason) => {
                    format!("mode=remote fmt={format} mime={mime} host={host} pre={reason}")
                }
                None => format!("mode=remote fmt={format} mime={mime} host={host}"),
            };
            self.record_diagnostic(note).await;
            Ok(Some(self.proxy_url_for(seq, is_hls)))
        }
    }

    async fn pause(&self) -> Result<(), PlayerError> {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            self.rodio.pause();
        }
        #[cfg(target_os = "android")]
        if self.using_native.load(Ordering::Relaxed) {
            crate::android_media::pause();
        }
        Ok(())
    }

    async fn resume(&self) -> Result<(), PlayerError> {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            self.rodio.resume();
        }
        #[cfg(target_os = "android")]
        if self.using_native.load(Ordering::Relaxed) {
            crate::android_media::resume();
        }
        Ok(())
    }

    async fn seek(&self, position_ms: u64) -> Result<(), PlayerError> {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            if let Err(err) = self.rodio.seek(position_ms) {
                warn!("native seek fallback ignored: {err}");
            }
        }
        #[cfg(target_os = "android")]
        if self.using_native.load(Ordering::Relaxed) {
            crate::android_media::seek(position_ms);
        }
        Ok(())
    }

    async fn set_volume(&self, volume: f32) -> Result<(), PlayerError> {
        let clamped = volume.clamp(0.0, 1.0);
        self.volume_bits
            .store((clamped as f64).to_bits(), Ordering::Relaxed);
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            self.rodio.set_volume(clamped);
        }
        #[cfg(target_os = "android")]
        if self.using_native.load(Ordering::Relaxed) {
            crate::android_media::set_volume(clamped);
        }
        Ok(())
    }

    async fn stop(&self) -> Result<(), PlayerError> {
        #[cfg(not(target_os = "android"))]
        self.rodio.stop();
        #[cfg(target_os = "android")]
        crate::android_media::stop();
        self.using_native.store(false, Ordering::Relaxed);
        self.clear_proxy_target().await;
        Ok(())
    }

    async fn position_ms(&self) -> Option<u64> {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            return self.rodio.position_ms();
        }
        #[cfg(target_os = "android")]
        if self.using_native.load(Ordering::Relaxed) {
            return crate::android_media::position_ms();
        }
        None
    }

    async fn is_finished(&self) -> bool {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            return self.rodio.is_finished();
        }
        #[cfg(target_os = "android")]
        if self.using_native.load(Ordering::Relaxed) {
            return crate::android_media::consume_completed();
        }
        false
    }
}

#[cfg(not(target_os = "android"))]
struct HlsAesKey {
    uri: String,
    iv: Option<[u8; 16]>,
}

#[cfg(not(target_os = "android"))]
async fn fetch_bytes_checked(
    http: &reqwest::Client,
    url: &str,
    headers: &HashMap<String, String>,
    max_bytes: usize,
) -> Result<Vec<u8>, PlayerError> {
    let header_map = build_header_map(headers, None);
    let resp = http
        .get(url)
        .headers(header_map)
        .send()
        .await
        .map_err(|err| PlayerError::AudioBackend(format!("HLS request failed: {err}")))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(PlayerError::AudioBackend(format!(
            "HLS endpoint returned HTTP {status}"
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|err| PlayerError::AudioBackend(format!("HLS read error: {err}")))?;
    if bytes.len() > max_bytes {
        return Err(PlayerError::AudioBackend(
            "HLS response exceeded size limit".to_owned(),
        ));
    }
    Ok(bytes.to_vec())
}

#[cfg(not(target_os = "android"))]
async fn resolve_hls_media_playlist(
    http: &reqwest::Client,
    playlist_url: &str,
    headers: &HashMap<String, String>,
) -> Result<(String, String), PlayerError> {
    let mut current_url = playlist_url.to_owned();
    for _ in 0..3 {
        let bytes = fetch_bytes_checked(http, &current_url, headers, MAX_PLAYLIST_BYTES).await?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if !text.contains("#EXT-X-STREAM-INF") {
            return Ok((current_url, text));
        }
        let base = Url::parse(&current_url).map_err(|err| {
            PlayerError::AudioBackend(format!("invalid HLS master playlist URL: {err}"))
        })?;
        let mut audio_uri: Option<String> = None;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if !line.starts_with("#EXT-X-MEDIA:") || !line.contains("TYPE=AUDIO") {
                continue;
            }
            let Some(uri) = extract_quoted_attr(line, "URI") else {
                continue;
            };
            if let Ok(joined) = base.join(uri) {
                audio_uri = Some(joined.to_string());
                break;
            }
        }
        let next_variant = if audio_uri.is_some() {
            audio_uri
        } else {
            let mut saw_stream_inf = false;
            let mut chosen: Option<String> = None;
            for raw_line in text.lines() {
                let line = raw_line.trim();
                if line.starts_with("#EXT-X-STREAM-INF") {
                    saw_stream_inf = true;
                    continue;
                }
                if saw_stream_inf && !line.is_empty() && !line.starts_with('#') {
                    if let Ok(joined) = base.join(line) {
                        chosen = Some(joined.to_string());
                        break;
                    }
                }
            }
            chosen
        };
        let Some(next) = next_variant else {
            return Ok((current_url, text));
        };
        current_url = next;
    }
    Err(PlayerError::AudioBackend(
        "HLS master playlist exceeded variant depth".to_owned(),
    ))
}

#[cfg(not(target_os = "android"))]
fn extract_quoted_attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=\"");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

#[cfg(not(target_os = "android"))]
fn parse_hls_key_tag(line: &str, base_url: &Url) -> Result<Option<HlsAesKey>, PlayerError> {
    if line.contains("METHOD=NONE") {
        return Ok(None);
    }
    if !line.contains("METHOD=AES-128") {
        return Err(PlayerError::AudioBackend(
            "unsupported HLS encryption method".to_owned(),
        ));
    }
    let uri_start = line
        .find("URI=\"")
        .ok_or_else(|| PlayerError::AudioBackend("HLS AES-128 key missing URI".to_owned()))?;
    let after_uri = &line[uri_start + 5..];
    let uri_end = after_uri
        .find('"')
        .ok_or_else(|| PlayerError::AudioBackend("unterminated HLS key URI".to_owned()))?;
    let abs_uri = base_url
        .join(&after_uri[..uri_end])
        .map_err(|err| PlayerError::AudioBackend(format!("invalid HLS key URI: {err}")))?;

    let mut iv = None;
    if let Some(iv_pos) = line.find("IV=0x").or_else(|| line.find("IV=0X")) {
        let hex_part = line[iv_pos + 5..]
            .split(',')
            .next()
            .unwrap_or_default()
            .trim();
        iv = parse_hex_iv(hex_part);
    }
    Ok(Some(HlsAesKey {
        uri: abs_uri.to_string(),
        iv,
    }))
}

#[cfg(not(target_os = "android"))]
fn parse_hex_iv(hex: &str) -> Option<[u8; 16]> {
    let clean = hex.trim();
    if clean.is_empty() || clean.len() > 32 {
        return None;
    }
    let padded = format!("{clean:0>32}");
    let mut out = [0u8; 16];
    for (idx, chunk) in padded.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(chunk).ok()?;
        out[idx] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

#[cfg(not(target_os = "android"))]
fn decrypt_aes128_cbc(
    key: &[u8; 16],
    iv: &[u8; 16],
    mut data: Vec<u8>,
) -> Result<Vec<u8>, PlayerError> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

    if data.is_empty() {
        return Ok(data);
    }
    let len = Aes128CbcDec::new(key.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut data)
        .map_err(|_| PlayerError::AudioBackend("HLS AES-128 segment decryption failed".to_owned()))?
        .len();
    data.truncate(len);
    Ok(data)
}

#[cfg(not(target_os = "android"))]
fn demux_mpeg_ts_audio(ts_data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ts_data.len());
    let mut audio_pid: Option<u16> = None;

    for pkt in ts_data.as_chunks::<188>().0 {
        if pkt[0] != 0x47 {
            continue;
        }
        let pid = ((u16::from(pkt[1]) & 0x1F) << 8) | u16::from(pkt[2]);
        let payload_start = (pkt[1] & 0x40) != 0;
        let has_adaptation = (pkt[3] & 0x20) != 0;
        let has_payload = (pkt[3] & 0x10) != 0;
        if !has_payload {
            continue;
        }

        let mut offset = 4usize;
        if has_adaptation {
            let adapt_len = usize::from(pkt[4]);
            offset = offset.saturating_add(1).saturating_add(adapt_len);
        }
        if offset >= 188 {
            continue;
        }
        let mut payload = &pkt[offset..];

        if payload_start
            && payload.len() >= 9
            && payload[0] == 0x00
            && payload[1] == 0x00
            && payload[2] == 0x01
        {
            let stream_id = payload[3];
            if (stream_id & 0xE0) == 0xC0 {
                audio_pid = Some(pid);
                let pes_header_len = 9usize.saturating_add(usize::from(payload[8]));
                if pes_header_len < payload.len() {
                    payload = &payload[pes_header_len..];
                    out.extend_from_slice(payload);
                }
            }
            continue;
        }

        if audio_pid == Some(pid) {
            out.extend_from_slice(payload);
        }
    }
    out
}

fn is_hls_stream(url: &str, mime_type: &str) -> bool {
    let mime = mime_type.to_ascii_lowercase();
    let path_lower = url
        .split('?')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    mime.contains("mpegurl") || mime.contains("hls") || path_lower.ends_with(".m3u8")
}

fn requires_browser_decoder(url: &str, mime_type: &str) -> bool {
    let mime = mime_type.to_ascii_lowercase();
    let path_lower = url
        .split('?')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    mime.contains("opus")
        || mime.contains("webm")
        || path_lower.ends_with(".opus")
        || path_lower.ends_with(".webm")
}

fn build_header_map(headers: &HashMap<String, String>, range_header: Option<&str>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(name, val);
        }
    }
    if let Some(val) = range_header.and_then(|range| HeaderValue::from_str(range).ok()) {
        map.insert(reqwest::header::RANGE, val);
    }
    map
}

async fn run_proxy_accept_loop(listener: TcpListener, proxy: Arc<ProxyState>) {
    loop {
        match listener.accept().await {
            Ok((socket, _addr)) => {
                let state = Arc::clone(&proxy);
                tokio::spawn(async move {
                    if let Err(err) = handle_proxy_connection(socket, state).await {
                        debug!("audio proxy connection ended: {err}");
                    }
                });
            }
            Err(err) => {
                warn!("audio proxy accept failed: {err}");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
}

async fn handle_proxy_connection(
    mut socket: TcpStream,
    proxy: Arc<ProxyState>,
) -> Result<(), String> {
    let req_bytes = read_http_head(&mut socket).await?;
    let head_str = String::from_utf8_lossy(&req_bytes);
    let mut lines = head_str.lines();
    let request_line = lines
        .next()
        .ok_or_else(|| "empty HTTP request".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();

    if method.eq_ignore_ascii_case("OPTIONS") {
        let resp = "HTTP/1.1 204 No Content\r\n\
             Access-Control-Allow-Origin: *\r\n\
             Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
             Access-Control-Allow-Headers: Range\r\n\
             Connection: close\r\n\r\n";
        socket
            .write_all(resp.as_bytes())
            .await
            .map_err(|err| format!("socket write error: {err}"))?;
        return Ok(());
    }

    if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
        write_simple_response(&mut socket, 405, "Method Not Allowed").await?;
        return Ok(());
    }

    let is_head = method.eq_ignore_ascii_case("HEAD");
    let mut range_header: Option<String> = None;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("range") {
                range_header = Some(val.trim().to_owned());
            }
        }
    }

    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let yt_player_path = format!("/yt-player/{}", proxy.token);
    if path == yt_player_path {
        return write_yt_player_html_response(&mut socket, query, is_head).await;
    }
    let resolved = resolve_authorized_url(&proxy, path, query).await;
    let Some((upstream_url, upstream_headers, fallback_mime, buffered_bytes)) = resolved else {
        write_simple_response(&mut socket, 403, "Forbidden").await?;
        return Ok(());
    };

    if let Some(bytes) = buffered_bytes {
        return write_buffered_response(
            &mut socket,
            &bytes,
            &fallback_mime,
            range_header.as_deref(),
            is_head,
        )
        .await;
    }

    let req_headers = build_header_map(&upstream_headers, range_header.as_deref());
    let req = if is_head {
        proxy.stream_http.head(&upstream_url)
    } else {
        proxy.stream_http.get(&upstream_url)
    };
    let mut upstream_resp = match req.headers(req_headers).send().await {
        Ok(r) => r,
        Err(err) => {
            let host = short_host(&upstream_url);
            *proxy.last_diagnostic.write().await = Some(format!("proxy 502 host={host}: {err}"));
            warn!("upstream proxy request error: {err}");
            write_simple_response(&mut socket, 502, "Bad Gateway").await?;
            return Ok(());
        }
    };

    let mut range_fallback_used = false;
    let mut synthetic_range: Option<(u64, u64, Option<u64>)> = None;

    let can_qrange = !upstream_resp.status().is_success()
        && upstream_url.contains("googlevideo.com/videoplayback");
    if can_qrange && range_header.is_none() {
        return stream_googlevideo_qrange_full(
            &mut socket,
            &proxy,
            &upstream_url,
            &upstream_headers,
            &fallback_mime,
            is_head,
        )
        .await;
    }
    let qrange_bounds = if can_qrange {
        range_header
            .as_deref()
            .and_then(|h| h.strip_prefix("bytes="))
            .and_then(parse_byte_range_start_end)
    } else {
        None
    };
    if let Some((start, end_opt)) = qrange_bounds {
        let total_clen = parse_query_clen(&upstream_url);
        let chunk_end = end_opt
            .unwrap_or_else(|| start.saturating_add(1024 * 1024 - 1))
            .min(total_clen.map_or(u64::MAX, |c| c.saturating_sub(1)));
        if let Ok(q_url) = build_googlevideo_range_url(&upstream_url, start, chunk_end) {
            let plain_headers = build_header_map(&upstream_headers, None);
            let retry_req = if is_head {
                proxy.stream_http.head(q_url)
            } else {
                proxy.stream_http.get(q_url)
            };
            if let Ok(retry_resp) = retry_req.headers(plain_headers).send().await {
                if retry_resp.status().is_success() {
                    upstream_resp = retry_resp;
                    synthetic_range = Some((start, chunk_end, total_clen));
                }
            }
        }
    }

    if synthetic_range.is_none()
        && range_header
            .as_deref()
            .is_some_and(|r| r.starts_with("bytes=0-"))
        && (upstream_resp.status() == reqwest::StatusCode::FORBIDDEN
            || upstream_resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE)
    {
        let plain_headers = build_header_map(&upstream_headers, None);
        let retry_req = if is_head {
            proxy.stream_http.head(&upstream_url)
        } else {
            proxy.stream_http.get(&upstream_url)
        };
        if let Ok(retry_resp) = retry_req.headers(plain_headers).send().await {
            if retry_resp.status().is_success() {
                upstream_resp = retry_resp;
                range_fallback_used = true;
            }
        }
    }

    let mut status = upstream_resp.status();
    if !status.is_success() {
        let host = short_host(&upstream_url);
        *proxy.last_diagnostic.write().await = Some(format!(
            "proxy HTTP {} host={host} range={}",
            status.as_u16(),
            range_header.as_deref().unwrap_or("none")
        ));
        warn!(status = %status, "audio proxy upstream returned non-success status");
    }
    let raw_content_type = upstream_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream");
    let content_type = if raw_content_type.eq_ignore_ascii_case("application/octet-stream")
        && !fallback_mime.is_empty()
    {
        fallback_mime
    } else {
        raw_content_type.to_owned()
    };
    let mut content_range = upstream_resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some((start, end, total_opt)) = synthetic_range {
        if status == reqwest::StatusCode::OK {
            status = reqwest::StatusCode::PARTIAL_CONTENT;
        }
        if content_range.is_none() {
            let total_str = total_opt.map_or_else(|| "*".to_owned(), |t| t.to_string());
            content_range = Some(format!("bytes {start}-{end}/{total_str}"));
        }
    }
    let accept_ranges = if range_fallback_used {
        "none".to_owned()
    } else {
        upstream_resp
            .headers()
            .get(reqwest::header::ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("bytes")
            .to_owned()
    };
    let content_len = upstream_resp.content_length();

    if !is_head && status.is_success() && is_hls_stream(&upstream_url, &content_type) {
        let bytes = match upstream_resp.bytes().await {
            Ok(b) if b.len() <= MAX_PLAYLIST_BYTES => b,
            Ok(_) => {
                write_simple_response(&mut socket, 502, "Playlist Too Large").await?;
                return Ok(());
            }
            Err(_) => {
                write_simple_response(&mut socket, 502, "Upstream Read Error").await?;
                return Ok(());
            }
        };
        let playlist_text = String::from_utf8_lossy(&bytes);
        let rewritten = rewrite_hls_playlist(&playlist_text, &upstream_url, &proxy).await;
        let header = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: application/vnd.apple.mpegurl\r\n\
             Content-Length: {}\r\n\
             Access-Control-Allow-Origin: *\r\n\
             Cache-Control: no-store\r\n\
             Connection: close\r\n\r\n",
            rewritten.len()
        );
        socket
            .write_all(header.as_bytes())
            .await
            .map_err(|e| format!("write header error: {e}"))?;
        socket
            .write_all(rewritten.as_bytes())
            .await
            .map_err(|e| format!("write body error: {e}"))?;
        return Ok(());
    }

    let reason = status.canonical_reason().unwrap_or("OK");
    let mut header = format!(
        "HTTP/1.1 {} {}\r\n\
         Content-Type: {}\r\n\
         Accept-Ranges: {}\r\n\
         Access-Control-Allow-Origin: *\r\n",
        status.as_u16(),
        reason,
        content_type,
        accept_ranges
    );
    if let Some(cr) = content_range {
        header.push_str(&format!("Content-Range: {cr}\r\n"));
    }
    if let Some(cl) = content_len {
        header.push_str(&format!("Content-Length: {cl}\r\n"));
    }
    header.push_str("Connection: close\r\n\r\n");

    socket
        .write_all(header.as_bytes())
        .await
        .map_err(|e| format!("write header error: {e}"))?;
    if is_head {
        return Ok(());
    }

    while let Some(chunk) = match upstream_resp.chunk().await {
        Ok(c) => c,
        Err(e) => {
            *proxy.last_diagnostic.write().await = Some(format!("upstream stream err: {e}"));
            return Err(format!("upstream stream error: {e}"));
        }
    } {
        socket
            .write_all(&chunk)
            .await
            .map_err(|e| format!("client write error: {e}"))?;
    }
    Ok(())
}

fn short_host(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

fn parse_query_clen(url: &str) -> Option<u64> {
    Url::parse(url).ok().and_then(|u| {
        u.query_pairs()
            .find_map(|(k, v)| (k == "clen").then(|| v.parse::<u64>().ok()).flatten())
    })
}

fn parse_byte_range_start_end(spec: &str) -> Option<(u64, Option<u64>)> {
    let (raw_start, raw_end) = spec.split_once('-')?;
    let start = raw_start.trim().parse::<u64>().ok()?;
    let end = if raw_end.trim().is_empty() {
        None
    } else {
        raw_end.trim().parse::<u64>().ok()
    };
    Some((start, end))
}

fn build_googlevideo_range_url(url: &str, start: u64, end: u64) -> Result<Url, String> {
    let mut parsed = Url::parse(url).map_err(|e| e.to_string())?;
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| k != "range")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut qp = parsed.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            qp.append_pair(&k, &v);
        }
        qp.append_pair("range", &format!("{start}-{end}"));
    }
    Ok(parsed)
}

async fn stream_googlevideo_qrange_full(
    socket: &mut TcpStream,
    proxy: &ProxyState,
    upstream_url: &str,
    upstream_headers: &HashMap<String, String>,
    fallback_mime: &str,
    is_head: bool,
) -> Result<(), String> {
    const CHUNK_SIZE: u64 = 512 * 1024;
    let clen_opt = parse_query_clen(upstream_url);
    let max_bytes = clen_opt.unwrap_or(256 * 1024 * 1024);

    let first_end = CHUNK_SIZE
        .saturating_sub(1)
        .min(max_bytes.saturating_sub(1));
    let Ok(first_url) = build_googlevideo_range_url(upstream_url, 0, first_end) else {
        write_simple_response(socket, 502, "Bad Gateway").await?;
        return Ok(());
    };
    let plain_headers = build_header_map(upstream_headers, None);
    let first_resp = match proxy
        .http
        .get(first_url)
        .headers(plain_headers)
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            *proxy.last_diagnostic.write().await = Some(format!("qrange request error: {err}"));
            write_simple_response(socket, 502, "Bad Gateway").await?;
            return Ok(());
        }
    };
    let first_status = first_resp.status();
    if !first_status.is_success() {
        let host = short_host(upstream_url);
        *proxy.last_diagnostic.write().await =
            Some(format!("qrange HTTP {} host={host}", first_status.as_u16()));
        write_simple_response(
            socket,
            first_status.as_u16(),
            first_status.canonical_reason().unwrap_or("Error"),
        )
        .await?;
        return Ok(());
    }

    let raw_ct = first_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream");
    let content_type =
        if raw_ct.eq_ignore_ascii_case("application/octet-stream") && !fallback_mime.is_empty() {
            fallback_mime.to_owned()
        } else {
            raw_ct.to_owned()
        };

    let mut header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: {content_type}\r\n\
         Accept-Ranges: bytes\r\n\
         Access-Control-Allow-Origin: *\r\n"
    );
    if let Some(clen) = clen_opt {
        header.push_str(&format!("Content-Length: {clen}\r\n"));
    }
    header.push_str("Connection: close\r\n\r\n");
    socket
        .write_all(header.as_bytes())
        .await
        .map_err(|e| format!("write header error: {e}"))?;
    if is_head {
        return Ok(());
    }

    let first_bytes = first_resp
        .bytes()
        .await
        .map_err(|e| format!("qrange chunk 0 error: {e}"))?;
    if first_bytes.is_empty() {
        return Ok(());
    }
    socket
        .write_all(&first_bytes)
        .await
        .map_err(|e| format!("client write error: {e}"))?;

    let mut offset = first_bytes.len() as u64;
    if clen_opt.is_none() && offset < CHUNK_SIZE {
        return Ok(());
    }

    while offset < max_bytes {
        let end = offset
            .saturating_add(CHUNK_SIZE)
            .saturating_sub(1)
            .min(max_bytes.saturating_sub(1));
        let Ok(next_url) = build_googlevideo_range_url(upstream_url, offset, end) else {
            break;
        };
        let next_headers = build_header_map(upstream_headers, None);
        let resp = match proxy.http.get(next_url).headers(next_headers).send().await {
            Ok(r) => r,
            Err(err) => return Err(format!("qrange stream error: {err}")),
        };
        if clen_opt.is_none() && resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            break;
        }
        if !resp.status().is_success() {
            return Err(format!("qrange HTTP {}", resp.status().as_u16()));
        }
        let chunk = resp
            .bytes()
            .await
            .map_err(|e| format!("qrange read error: {e}"))?;
        if chunk.is_empty() {
            break;
        }
        let chunk_len = chunk.len() as u64;
        socket
            .write_all(&chunk)
            .await
            .map_err(|e| format!("client write error: {e}"))?;
        offset = offset.saturating_add(chunk_len);
        if clen_opt.is_none() && chunk_len < CHUNK_SIZE {
            break;
        }
    }
    Ok(())
}

fn infer_audio_mime(url: &str, format: &str) -> String {
    let fmt = format.to_ascii_lowercase();
    if fmt == "aac" || fmt == "m4a" || fmt.contains("audio/mp4") {
        return "audio/mp4".to_owned();
    }
    if fmt == "opus" || fmt == "webm" || fmt.contains("audio/webm") {
        return "audio/webm; codecs=\"opus\"".to_owned();
    }
    if fmt == "mp4" || fmt.contains("video/mp4") {
        return "video/mp4".to_owned();
    }
    if fmt == "mp3" || fmt.contains("mpeg") {
        return "audio/mpeg".to_owned();
    }
    if fmt == "ogg" || fmt.contains("ogg") {
        return "audio/ogg".to_owned();
    }
    if fmt == "flac" || fmt.contains("flac") {
        return "audio/flac".to_owned();
    }
    let path_lower = url
        .split('?')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if path_lower.ends_with(".m4a") {
        "audio/mp4".to_owned()
    } else if path_lower.ends_with(".webm") {
        "audio/webm; codecs=\"opus\"".to_owned()
    } else if path_lower.ends_with(".mp4") {
        "video/mp4".to_owned()
    } else if path_lower.ends_with(".mp3") {
        "audio/mpeg".to_owned()
    } else {
        "application/octet-stream".to_owned()
    }
}

async fn write_buffered_response(
    socket: &mut TcpStream,
    bytes: &[u8],
    content_type: &str,
    range_header: Option<&str>,
    is_head: bool,
) -> Result<(), String> {
    let total = bytes.len();
    let (status_line, start, end) = if let Some(spec) = range_header
        .and_then(|h| h.strip_prefix("bytes="))
        .filter(|_| total > 0)
    {
        let (raw_start, raw_end) = spec.split_once('-').unwrap_or((spec, ""));
        let (start, end) = if raw_start.trim().is_empty() {
            let suffix = raw_end.trim().parse::<usize>().unwrap_or(0);
            if suffix == 0 {
                write_simple_response(socket, 416, "Range Not Satisfiable").await?;
                return Ok(());
            }
            let s = total.saturating_sub(suffix);
            (s, total - 1)
        } else {
            let s = raw_start.trim().parse::<usize>().unwrap_or(0);
            if s >= total {
                write_simple_response(socket, 416, "Range Not Satisfiable").await?;
                return Ok(());
            }
            let e = raw_end
                .trim()
                .parse::<usize>()
                .map(|val| val.min(total - 1))
                .unwrap_or(total - 1);
            (s, e.max(s))
        };
        ("HTTP/1.1 206 Partial Content", start, end)
    } else {
        ("HTTP/1.1 200 OK", 0, total.saturating_sub(1))
    };

    let slice = if total == 0 {
        &[][..]
    } else {
        &bytes[start..=end]
    };
    let mut header = format!(
        "{status_line}\r\n\
         Content-Type: {content_type}\r\n\
         Accept-Ranges: bytes\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Content-Length: {}\r\n",
        slice.len()
    );
    if status_line.contains("206") && total > 0 {
        header.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
    }
    header.push_str("Connection: close\r\n\r\n");

    socket
        .write_all(header.as_bytes())
        .await
        .map_err(|e| format!("write header error: {e}"))?;
    if !is_head && !slice.is_empty() {
        socket
            .write_all(slice)
            .await
            .map_err(|e| format!("write body error: {e}"))?;
    }
    Ok(())
}

type ResolvedProxyTarget = (
    String,
    HashMap<String, String>,
    String,
    Option<Arc<Vec<u8>>>,
);

async fn resolve_authorized_url(
    proxy: &ProxyState,
    path: &str,
    query: &str,
) -> Option<ResolvedProxyTarget> {
    let targets = proxy.targets.read().await;
    let stream_prefix = format!("/stream/{}", proxy.token);
    if path == stream_prefix || path.starts_with(&format!("{stream_prefix}/")) {
        let rest = path
            .strip_prefix(&stream_prefix)
            .unwrap_or("")
            .trim_start_matches('/');
        let requested_seq = rest
            .split('/')
            .next()
            .and_then(|seg| seg.parse::<u64>().ok());
        let selected = match requested_seq {
            Some(seq) => targets
                .iter()
                .rev()
                .find(|(id, _)| *id == seq)
                .map(|(_, t)| t.clone()),
            None => targets.back().map(|(_, t)| t.clone()),
        }?;
        return match selected {
            ProxyTarget::Remote {
                url,
                headers,
                fallback_mime,
            } => Some((url, headers, fallback_mime, None)),
            ProxyTarget::Buffered {
                bytes,
                content_type,
            } => Some((String::new(), HashMap::new(), content_type, Some(bytes))),
        };
    }

    let hls_prefix = format!("/hls/{}", proxy.token);
    if path == hls_prefix {
        let (headers, fallback_mime) = targets.iter().rev().find_map(|(_, t)| match t {
            ProxyTarget::Remote {
                headers,
                fallback_mime,
                ..
            } => Some((headers.clone(), fallback_mime.clone())),
            ProxyTarget::Buffered { .. } => None,
        })?;
        let encoded = query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find_map(|(k, v)| if k == "u" { Some(v) } else { None })?;
        let decoded = URL_SAFE_NO_PAD.decode(encoded.as_bytes()).ok()?;
        let url_str = String::from_utf8(decoded).ok()?;
        let allowed = proxy.allowed_hls_urls.read().await.contains(&url_str);
        if allowed {
            return Some((url_str, headers, fallback_mime, None));
        }
    }

    None
}

async fn rewrite_hls_playlist(text: &str, base_url: &str, proxy: &ProxyState) -> String {
    let Ok(base) = Url::parse(base_url) else {
        return text.to_owned();
    };
    let mut new_urls = Vec::new();
    let mut out = String::with_capacity(text.len() + 256);

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out.push('\n');
            continue;
        }
        if trimmed.starts_with('#') {
            let rewritten_tag = rewrite_uri_attribute(trimmed, &base, proxy, &mut new_urls);
            out.push_str(&rewritten_tag);
            out.push('\n');
            continue;
        }
        if let Ok(abs) = base.join(trimmed) {
            let abs_str = abs.to_string();
            let proxied = build_hls_segment_url(proxy, &abs_str, &mut new_urls);
            out.push_str(&proxied);
        } else {
            out.push_str(trimmed);
        }
        out.push('\n');
    }

    if !new_urls.is_empty() {
        let mut allowed = proxy.allowed_hls_urls.write().await;
        for u in new_urls {
            allowed.insert(u);
        }
    }
    out
}

fn rewrite_uri_attribute(
    line: &str,
    base: &Url,
    proxy: &ProxyState,
    recorded: &mut Vec<String>,
) -> String {
    let Some(idx) = line.find("URI=\"") else {
        return line.to_owned();
    };
    let before = &line[..idx + 5];
    let rest = &line[idx + 5..];
    let Some(end_quote) = rest.find('"') else {
        return line.to_owned();
    };
    let raw_uri = &rest[..end_quote];
    let after = &rest[end_quote..];
    let Ok(abs) = base.join(raw_uri) else {
        return line.to_owned();
    };
    let proxied = build_hls_segment_url(proxy, abs.as_str(), recorded);
    format!("{before}{proxied}{after}")
}

fn build_hls_segment_url(proxy: &ProxyState, abs_url: &str, recorded: &mut Vec<String>) -> String {
    if !abs_url.starts_with("https://") && !abs_url.starts_with("http://") {
        return abs_url.to_owned();
    }
    recorded.push(abs_url.to_owned());
    let encoded = URL_SAFE_NO_PAD.encode(abs_url.as_bytes());
    format!(
        "http://127.0.0.1:{}/hls/{}?u={encoded}",
        proxy.port, proxy.token
    )
}

async fn read_http_head(socket: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0_u8; 1024];
    loop {
        let n = socket
            .read(&mut chunk)
            .await
            .map_err(|e| format!("socket read error: {e}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16 * 1024 {
            break;
        }
    }
    Ok(buf)
}

async fn write_simple_response(
    socket: &mut TcpStream,
    code: u16,
    reason: &str,
) -> Result<(), String> {
    let body = format!("{code} {reason}\n");
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\n\
         Content-Type: text/plain\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Connection: close\r\n\r\n{}",
        body.len(),
        body
    );
    socket
        .write_all(resp.as_bytes())
        .await
        .map_err(|e| format!("write error: {e}"))
}

fn sanitize_youtube_video_id(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return None;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        .then_some(trimmed)
}

async fn write_yt_player_html_response(
    socket: &mut TcpStream,
    query: &str,
    is_head: bool,
) -> Result<(), String> {
    let initial_video_id = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(k, v)| (k == "v").then(|| sanitize_youtube_video_id(v)).flatten())
        .unwrap_or("");
    let html = YT_PLAYER_BRIDGE_HTML.replace("__INITIAL_VIDEO_ID__", initial_video_id);
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Referrer-Policy: strict-origin-when-cross-origin\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        html.len()
    );
    socket
        .write_all(header.as_bytes())
        .await
        .map_err(|e| format!("write header error: {e}"))?;
    if !is_head {
        socket
            .write_all(html.as_bytes())
            .await
            .map_err(|e| format!("write body error: {e}"))?;
    }
    Ok(())
}

const YT_PLAYER_BRIDGE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="referrer" content="strict-origin-when-cross-origin" />
  <style>
    html, body, #yt-player { margin: 0; padding: 0; width: 100%; height: 100%; overflow: hidden; background: #0D0F14; }
  </style>
</head>
<body>
  <div id="yt-player"></div>
  <script>
    (function () {
      const VALID_ID = /^[A-Za-z0-9_-]{1,32}$/;
      let player = null;
      let ready = false;
      let pendingCmds = [];
      let desiredVolume = 100;
      let shouldPlay = false;
      let tickTimer = null;
      let kickTimer = null;

      function emit(payload) {
        try {
          if (window.parent && window.parent !== window) {
            window.parent.postMessage(Object.assign({ ns: "ig-yt" }, payload), "*");
          }
        } catch (_) {}
      }

      function safeId(raw) {
        return typeof raw === "string" && VALID_ID.test(raw) ? raw : "";
      }

      function stopTicker() {
        if (tickTimer !== null) {
          clearInterval(tickTimer);
          tickTimer = null;
        }
      }

      function clearKick() {
        if (kickTimer !== null) {
          clearTimeout(kickTimer);
          kickTimer = null;
        }
      }

      function scheduleAutoplayKick() {
        clearKick();
        if (!shouldPlay) return;
        kickTimer = setTimeout(function () {
          if (!player || !ready || !shouldPlay) return;
          try {
            const st = player.getPlayerState();
            if (st === -1 || st === 5) {
              player.mute();
              player.playVideo();
              setTimeout(function () {
                try {
                  if (!player || !ready || !shouldPlay) return;
                  const st2 = player.getPlayerState();
                  if (st2 === 1 || st2 === 3) {
                    player.unMute();
                    player.setVolume(desiredVolume);
                  } else {
                    emit({ event: "autoplayBlocked", ytState: st2 });
                  }
                } catch (_) {}
              }, 900);
            }
          } catch (_) {}
        }, 1100);
      }

      function startTicker() {
        if (tickTimer !== null) return;
        tickTimer = setInterval(function () {
          if (!player || !ready) return;
          try {
            const st = player.getPlayerState();
            if (st === 1) {
              emit({
                event: "progress",
                currentTime: Number(player.getCurrentTime() || 0),
                duration: Number(player.getDuration() || 0)
              });
            }
          } catch (_) {}
        }, 500);
      }

      function applyCommand(msg) {
        if (!msg || typeof msg !== "object" || msg.ns !== "ig-yt") return;
        if (typeof msg.volume === "number" && Number.isFinite(msg.volume)) {
          desiredVolume = Math.max(0, Math.min(100, Math.round(msg.volume * 100)));
        }
        if (!ready || !player) {
          if (msg.cmd === "load") {
            pendingCmds = [msg];
          } else {
            pendingCmds.push(msg);
          }
          return;
        }
        try {
          player.setVolume(desiredVolume);
          if (msg.cmd === "load") {
            const vid = safeId(msg.videoId);
            if (!vid) return;
            const startSec = typeof msg.startSeconds === "number" && Number.isFinite(msg.startSeconds)
              ? Math.max(0, msg.startSeconds)
              : 0;
            shouldPlay = msg.autoplay !== false;
            if (shouldPlay) {
              player.unMute();
              player.setVolume(desiredVolume);
              player.loadVideoById({ videoId: vid, startSeconds: startSec });
              scheduleAutoplayKick();
            } else {
              clearKick();
              player.cueVideoById({ videoId: vid, startSeconds: startSec });
            }
          } else if (msg.cmd === "play") {
            shouldPlay = true;
            player.unMute();
            player.setVolume(desiredVolume);
            player.playVideo();
            scheduleAutoplayKick();
          } else if (msg.cmd === "pause") {
            shouldPlay = false;
            clearKick();
            player.pauseVideo();
          } else if (msg.cmd === "seek") {
            const pos = typeof msg.positionSec === "number" && Number.isFinite(msg.positionSec)
              ? Math.max(0, msg.positionSec)
              : 0;
            player.seekTo(pos, true);
          } else if (msg.cmd === "volume") {
            player.setVolume(desiredVolume);
          } else if (msg.cmd === "stop") {
            shouldPlay = false;
            clearKick();
            stopTicker();
            player.stopVideo();
          }
        } catch (err) {
          emit({ event: "error", code: -1, detail: String(err) });
        }
      }

      window.addEventListener("message", function (ev) {
        if (ev.source !== window.parent) return;
        applyCommand(ev.data);
      });

      const initialId = safeId("__INITIAL_VIDEO_ID__");

      window.onYouTubeIframeAPIReady = function () {
        const opts = {
          width: "320",
          height: "180",
          playerVars: {
            autoplay: initialId ? 1 : 0,
            controls: 0,
            disablekb: 1,
            fs: 0,
            modestbranding: 1,
            playsinline: 1,
            rel: 0,
            origin: window.location.origin
          },
          events: {
            onReady: function () {
              ready = true;
              try {
                player.setVolume(desiredVolume);
              } catch (_) {}
              emit({ event: "ready" });
              const queued = pendingCmds.slice();
              pendingCmds = [];
              for (let i = 0; i < queued.length; i++) {
                applyCommand(queued[i]);
              }
            },
            onStateChange: function (ev) {
              const st = ev && typeof ev.data === "number" ? ev.data : -1;
              let currentTime = 0;
              let duration = 0;
              try {
                currentTime = Number(player.getCurrentTime() || 0);
                duration = Number(player.getDuration() || 0);
              } catch (_) {}
              if (st === 1 || st === 3) {
                clearKick();
              }
              if (st === 1) {
                startTicker();
              } else {
                stopTicker();
              }
              if (st === 0) {
                emit({ event: "ended", duration: duration || currentTime });
              } else {
                emit({ event: "state", ytState: st, currentTime: currentTime, duration: duration });
              }
            },
            onError: function (ev) {
              clearKick();
              stopTicker();
              const code = ev && typeof ev.data === "number" ? ev.data : -1;
              emit({ event: "error", code: code });
            }
          }
        };
        if (initialId) {
          opts.videoId = initialId;
        }
        player = new YT.Player("yt-player", opts);
      };

      const s = document.createElement("script");
      s.src = "https://www.youtube.com/iframe_api";
      s.async = true;
      s.onerror = function () {
        emit({ event: "error", code: -2 });
      };
      document.head.appendChild(s);
    })();
  </script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rewrites_hls_manifest_and_whitelists_segments() {
        let mut initial_targets = VecDeque::new();
        initial_targets.push_back((
            1,
            ProxyTarget::Remote {
                url: "https://cdn.example.com/hls/master.m3u8".to_owned(),
                headers: HashMap::new(),
                fallback_mime: String::new(),
            },
        ));
        let state = ProxyState {
            token: "secret123".to_owned(),
            port: 43210,
            http: reqwest::Client::new(),
            stream_http: reqwest::Client::new(),
            targets: RwLock::new(initial_targets),
            allowed_hls_urls: RwLock::new(AllowedUrlSet::default()),
            stream_seq: AtomicU64::new(1),
            last_diagnostic: RwLock::new(None),
        };
        let manifest = concat!(
            "#EXTM3U\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n",
            "seg1.ts\n",
            "https://cdn.example.com/seg2.ts\n",
        );
        let rewritten =
            rewrite_hls_playlist(manifest, "https://cdn.example.com/hls/master.m3u8", &state).await;

        assert!(rewritten.contains("http://127.0.0.1:43210/hls/secret123?u="));
        let allowed = state.allowed_hls_urls.read().await;
        assert!(allowed.contains("https://cdn.example.com/hls/key.bin"));
        assert!(allowed.contains("https://cdn.example.com/hls/seg1.ts"));
        assert!(allowed.contains("https://cdn.example.com/seg2.ts"));
    }

    #[tokio::test]
    async fn proxy_streams_with_auth_token_and_range_header() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let upstream_port = upstream.local_addr().expect("addr").port();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = upstream.accept().await {
                let req = read_http_head(&mut s).await.expect("read");
                let text = String::from_utf8_lossy(&req).to_ascii_lowercase();
                assert!(text.contains("authorization: bearer secret"));
                assert!(text.contains("range: bytes=0-4"));
                let resp = "HTTP/1.1 206 Partial Content\r\n\
                     Content-Type: audio/mpeg\r\n\
                     Content-Range: bytes 0-4/10\r\n\
                     Content-Length: 5\r\n\
                     Connection: close\r\n\r\nhello";
                s.write_all(resp.as_bytes()).await.expect("write");
            }
        });

        let sink = HybridAudioSink::new().await.expect("sink");
        let mut headers = HashMap::new();
        headers.insert("Authorization".to_owned(), "Bearer secret".to_owned());
        let seq = sink
            .set_proxy_target(
                format!("http://127.0.0.1:{upstream_port}/track.mp3"),
                headers,
            )
            .await;

        let local_url = sink.proxy_url_for(seq, false);
        let client = reqwest::Client::new();
        let forbidden = client
            .get(format!("http://127.0.0.1:{}/stream/wrong", sink.proxy.port))
            .send()
            .await
            .expect("req");
        assert_eq!(forbidden.status().as_u16(), 403);

        let ok = client
            .get(local_url)
            .header("Range", "bytes=0-4")
            .send()
            .await
            .expect("req");
        assert_eq!(ok.status().as_u16(), 206);
        assert_eq!(ok.text().await.expect("body"), "hello");
    }

    #[tokio::test]
    async fn serves_yt_player_html_with_valid_token_only() {
        let sink = HybridAudioSink::new().await.expect("sink");
        let client = reqwest::Client::new();

        let forbidden = client
            .get(format!(
                "http://127.0.0.1:{}/yt-player/wrong",
                sink.proxy.port
            ))
            .send()
            .await
            .expect("req");
        assert_eq!(forbidden.status().as_u16(), 403);

        let embed_url = format!(
            "{}?v={}",
            sink.yt_embed_base_url().replace("localhost", "127.0.0.1"),
            "dQw4w9WgXcQ<script>"
        );
        let ok = client.get(embed_url).send().await.expect("req");
        assert_eq!(ok.status().as_u16(), 200);
        assert_eq!(
            ok.headers()
                .get("referrer-policy")
                .and_then(|v| v.to_str().ok()),
            Some("strict-origin-when-cross-origin")
        );
        let html = ok.text().await.expect("html");
        assert!(html.contains("https://www.youtube.com/iframe_api"));
        assert!(!html.contains("<script>\""));
    }

    #[tokio::test]
    async fn proxy_retains_recent_seq_targets_across_stop_and_switch() {
        let sink = HybridAudioSink::new().await.expect("sink");
        let seq1 = sink
            .set_buffered_target(Arc::new(b"track-one".to_vec()), "audio/mpeg".to_owned())
            .await;
        let url1 = sink.proxy_url_for(seq1, false);
        sink.stop().await.expect("stop");
        let seq2 = sink
            .set_buffered_target(Arc::new(b"track-two".to_vec()), "audio/mpeg".to_owned())
            .await;
        let url2 = sink.proxy_url_for(seq2, false);

        let client = reqwest::Client::new();
        let r1 = client.get(url1).send().await.expect("r1");
        assert_eq!(r1.status().as_u16(), 200);
        assert_eq!(r1.text().await.expect("b1"), "track-one");

        let r2 = client.get(url2).send().await.expect("r2");
        assert_eq!(r2.status().as_u16(), 200);
        assert_eq!(r2.text().await.expect("b2"), "track-two");
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn demuxes_mpeg_ts_audio_stream_to_adts_frames() {
        let mut pkt = [0xFFu8; 188];
        pkt[0] = 0x47;
        pkt[1] = 0x41;
        pkt[2] = 0x00;
        pkt[3] = 0x10;
        // PES header: 00 00 01 C0 + len(2) + flags(2) + header_len(0)
        pkt[4] = 0x00;
        pkt[5] = 0x00;
        pkt[6] = 0x01;
        pkt[7] = 0xC0;
        pkt[8] = 0x00;
        pkt[9] = 0x00;
        pkt[10] = 0x80;
        pkt[11] = 0x00;
        pkt[12] = 0x00;
        // Fake ADTS header + payload
        pkt[13] = 0xFF;
        pkt[14] = 0xF1;
        let out = demux_mpeg_ts_audio(&pkt);
        assert_eq!(&out[..2], &[0xFF, 0xF1]);
        assert_eq!(out.len(), 188 - 13);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn decrypts_hls_aes128_cbc_segment() {
        use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

        let key = [0x11u8; 16];
        let iv = [0x22u8; 16];
        let plain = b"adts-audio-frame";
        let mut buf = [0u8; 32];
        buf[..plain.len()].copy_from_slice(plain);
        let ct_len = Aes128CbcEnc::new(&key.into(), &iv.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len())
            .expect("encrypt")
            .len();

        let decrypted = decrypt_aes128_cbc(&key, &iv, buf[..ct_len].to_vec()).expect("decrypt");
        assert_eq!(decrypted.as_slice(), plain);
    }
}
