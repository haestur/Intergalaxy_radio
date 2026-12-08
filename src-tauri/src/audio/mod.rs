//! Hybrid audio output engine: native Desktop `rodio` decoder + authenticated HTTP proxy.

use std::collections::{HashMap, HashSet, VecDeque};
#[cfg(not(target_os = "android"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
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
const MAX_NATIVE_AUDIO_BYTES: usize = 96 * 1024 * 1024;
const MAX_ALLOWED_HLS_URLS: usize = 2048;

#[derive(Clone)]
struct ProxyTarget {
    url: String,
    headers: HashMap<String, String>,
}

struct ProxyState {
    token: String,
    port: u16,
    http: reqwest::Client,
    active_target: RwLock<Option<ProxyTarget>>,
    allowed_hls_urls: RwLock<AllowedUrlSet>,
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

    use rodio::{Decoder, OutputStream, Sink};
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
        available: Arc<AtomicBool>,
        playing_or_paused: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
        position_ms: Arc<AtomicU64>,
    }

    impl DesktopRodioHandle {
        pub fn spawn() -> Self {
            let (cmd_tx, cmd_rx) = mpsc::channel::<RodioCmd>();
            let available = Arc::new(AtomicBool::new(false));
            let playing_or_paused = Arc::new(AtomicBool::new(false));
            let finished = Arc::new(AtomicBool::new(false));
            let position_ms = Arc::new(AtomicU64::new(0));

            let avail_clone = Arc::clone(&available);
            let active_clone = Arc::clone(&playing_or_paused);
            let fin_clone = Arc::clone(&finished);
            let pos_clone = Arc::clone(&position_ms);

            let spawn_res = std::thread::Builder::new()
                .name("rodio-audio".to_owned())
                .spawn(move || {
                    run_rodio_loop(cmd_rx, avail_clone, active_clone, fin_clone, pos_clone);
                });
            if let Err(err) = spawn_res {
                warn!("failed to spawn desktop rodio thread: {err}");
            }

            Self {
                cmd_tx,
                available,
                playing_or_paused,
                finished,
                position_ms,
            }
        }

        pub fn is_available(&self) -> bool {
            self.available.load(Ordering::Relaxed)
        }

        pub fn play_bytes(&self, bytes: Vec<u8>, volume: f32) -> Result<(), String> {
            if !self.is_available() {
                return Err("desktop audio output device unavailable".to_owned());
            }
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
            self.finished.load(Ordering::Relaxed)
        }
    }

    fn run_rodio_loop(
        cmd_rx: mpsc::Receiver<RodioCmd>,
        available: Arc<AtomicBool>,
        playing_or_paused: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
        position_ms: Arc<AtomicU64>,
    ) {
        let output = match OutputStream::try_default() {
            Ok(out) => out,
            Err(err) => {
                warn!("rodio output stream unavailable, falling back to webview audio: {err}");
                drain_unavailable_loop(cmd_rx);
                return;
            }
        };
        let (_stream, stream_handle) = output;
        let mut sink: Option<Sink> = None;
        available.store(true, Ordering::Relaxed);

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

                        let res = (|| {
                            let decoder = Decoder::new(Cursor::new(bytes))
                                .map_err(|err| format!("decoder init failed: {err}"))?;
                            let new_sink = Sink::try_new(&stream_handle)
                                .map_err(|err| format!("sink init failed: {err}"))?;
                            new_sink.set_volume(volume.clamp(0.0, 1.0));
                            new_sink.append(decoder);
                            new_sink.play();
                            sink = Some(new_sink);
                            playing_or_paused.store(true, Ordering::Relaxed);
                            Ok(())
                        })();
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

    fn drain_unavailable_loop(cmd_rx: mpsc::Receiver<RodioCmd>) {
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                RodioCmd::Load { reply, .. } | RodioCmd::Seek { reply, .. } => {
                    let _ = reply.send(Err("desktop audio output unavailable".to_owned()));
                }
                RodioCmd::Pause | RodioCmd::Resume | RodioCmd::SetVolume(_) | RodioCmd::Stop => {}
            }
        }
    }
}

/// Hybrid audio backend combining Desktop `rodio` decoding and an authenticated HTTP proxy.
pub struct HybridAudioSink {
    proxy: Arc<ProxyState>,
    using_native: AtomicBool,
    #[cfg(not(target_os = "android"))]
    volume_bits: AtomicU64,
    #[cfg(not(target_os = "android"))]
    rodio: desktop_rodio::DesktopRodioHandle,
}

impl HybridAudioSink {
    /// Binds the ephemeral loopback proxy server on `127.0.0.1:0` and starts Desktop audio.
    pub async fn new() -> Result<Self, PlayerError> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|err| {
                PlayerError::AudioBackend(format!("failed to create audio http client: {err}"))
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
            active_target: RwLock::new(None),
            allowed_hls_urls: RwLock::new(AllowedUrlSet::default()),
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
            #[cfg(not(target_os = "android"))]
            volume_bits: AtomicU64::new(1.0_f64.to_bits()),
            #[cfg(not(target_os = "android"))]
            rodio,
        })
    }

    #[cfg(not(target_os = "android"))]
    fn current_volume(&self) -> f32 {
        (f64::from_bits(self.volume_bits.load(Ordering::Relaxed)) as f32).clamp(0.0, 1.0)
    }

    fn proxy_url_for(&self, is_hls: bool) -> String {
        let suffix = if is_hls { "/index.m3u8" } else { "" };
        format!(
            "http://127.0.0.1:{}/stream/{}{suffix}",
            self.proxy.port, self.proxy.token
        )
    }

    async fn set_proxy_target(&self, url: String, headers: HashMap<String, String>) {
        self.proxy.allowed_hls_urls.write().await.clear();
        let mut guard = self.proxy.active_target.write().await;
        *guard = Some(ProxyTarget { url, headers });
    }

    async fn clear_proxy_target(&self) {
        self.proxy.allowed_hls_urls.write().await.clear();
        let mut guard = self.proxy.active_target.write().await;
        *guard = None;
    }

    #[cfg(not(target_os = "android"))]
    async fn fetch_direct_bytes(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
    ) -> Result<Vec<u8>, PlayerError> {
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
        if bytes.len() > MAX_NATIVE_AUDIO_BYTES {
            return Err(PlayerError::AudioBackend(
                "stream exceeds native in-memory buffer limit".to_owned(),
            ));
        }
        Ok(bytes.to_vec())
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
        let requires_webview_proxy =
            cfg!(target_os = "android") || is_hls || requires_browser_decoder(url, format);

        if requires_webview_proxy {
            self.using_native.store(false, Ordering::Relaxed);
            self.set_proxy_target(url.clone(), headers.clone()).await;
            return Ok(Some(self.proxy_url_for(is_hls)));
        }

        #[cfg(not(target_os = "android"))]
        if self.rodio.is_available() {
            let bytes = self.fetch_direct_bytes(url, headers).await?;
            let volume = self.current_volume();
            let rodio_res = self.rodio.play_bytes(bytes, volume);
            match rodio_res {
                Ok(()) => {
                    self.clear_proxy_target().await;
                    self.using_native.store(true, Ordering::Relaxed);
                    return Ok(None);
                }
                Err(err) => {
                    debug!("native rodio playback unavailable for stream, using proxy: {err}");
                }
            }
        }

        self.using_native.store(false, Ordering::Relaxed);
        self.set_proxy_target(url.clone(), headers.clone()).await;
        Ok(Some(self.proxy_url_for(false)))
    }

    async fn pause(&self) -> Result<(), PlayerError> {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            self.rodio.pause();
        }
        Ok(())
    }

    async fn resume(&self) -> Result<(), PlayerError> {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            self.rodio.resume();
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
        let _ = position_ms;
        Ok(())
    }

    async fn set_volume(&self, volume: f32) -> Result<(), PlayerError> {
        let clamped = volume.clamp(0.0, 1.0);
        #[cfg(not(target_os = "android"))]
        {
            self.volume_bits
                .store((clamped as f64).to_bits(), Ordering::Relaxed);
            if self.using_native.load(Ordering::Relaxed) {
                self.rodio.set_volume(clamped);
            }
        }
        #[cfg(target_os = "android")]
        let _ = clamped;
        Ok(())
    }

    async fn stop(&self) -> Result<(), PlayerError> {
        #[cfg(not(target_os = "android"))]
        self.rodio.stop();
        self.using_native.store(false, Ordering::Relaxed);
        self.clear_proxy_target().await;
        Ok(())
    }

    async fn position_ms(&self) -> Option<u64> {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            return self.rodio.position_ms();
        }
        None
    }

    async fn is_finished(&self) -> bool {
        #[cfg(not(target_os = "android"))]
        if self.using_native.load(Ordering::Relaxed) {
            return self.rodio.is_finished();
        }
        false
    }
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
    let resolved = resolve_authorized_url(&proxy, path, query).await;
    let Some((upstream_url, upstream_headers)) = resolved else {
        write_simple_response(&mut socket, 403, "Forbidden").await?;
        return Ok(());
    };

    let req_headers = build_header_map(&upstream_headers, range_header.as_deref());
    let req = if is_head {
        proxy.http.head(&upstream_url)
    } else {
        proxy.http.get(&upstream_url)
    };
    let mut upstream_resp = match req.headers(req_headers).send().await {
        Ok(r) => r,
        Err(err) => {
            warn!("upstream proxy request error: {err}");
            write_simple_response(&mut socket, 502, "Bad Gateway").await?;
            return Ok(());
        }
    };

    let status = upstream_resp.status();
    let content_type = upstream_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let content_range = upstream_resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let accept_ranges = upstream_resp
        .headers()
        .get(reqwest::header::ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("bytes")
        .to_owned();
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

    while let Some(chunk) = upstream_resp
        .chunk()
        .await
        .map_err(|e| format!("upstream stream error: {e}"))?
    {
        socket
            .write_all(&chunk)
            .await
            .map_err(|e| format!("client write error: {e}"))?;
    }
    Ok(())
}

async fn resolve_authorized_url(
    proxy: &ProxyState,
    path: &str,
    query: &str,
) -> Option<(String, HashMap<String, String>)> {
    let active = proxy.active_target.read().await.clone()?;
    let stream_prefix = format!("/stream/{}", proxy.token);
    if path == stream_prefix || path.starts_with(&format!("{stream_prefix}/")) {
        return Some((active.url, active.headers));
    }

    let hls_prefix = format!("/hls/{}", proxy.token);
    if path == hls_prefix {
        let encoded = query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find_map(|(k, v)| if k == "u" { Some(v) } else { None })?;
        let decoded = URL_SAFE_NO_PAD.decode(encoded.as_bytes()).ok()?;
        let url_str = String::from_utf8(decoded).ok()?;
        let allowed = proxy.allowed_hls_urls.read().await.contains(&url_str);
        if allowed {
            return Some((url_str, active.headers));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rewrites_hls_manifest_and_whitelists_segments() {
        let state = ProxyState {
            token: "secret123".to_owned(),
            port: 43210,
            http: reqwest::Client::new(),
            active_target: RwLock::new(Some(ProxyTarget {
                url: "https://cdn.example.com/hls/master.m3u8".to_owned(),
                headers: HashMap::new(),
            })),
            allowed_hls_urls: RwLock::new(AllowedUrlSet::default()),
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
        sink.set_proxy_target(
            format!("http://127.0.0.1:{upstream_port}/track.mp3"),
            headers,
        )
        .await;

        let local_url = sink.proxy_url_for(false);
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
}
