#!/usr/bin/env python3
"""Configures generated Tauri v2 Android project for background media playback,
scoped localhost cleartext traffic, edge-to-edge display, and external browser auth."""

from pathlib import Path
import re
import xml.etree.ElementTree as ET

ANDROID_NS = "http://schemas.android.com/apk/res/android"
TOOLS_NS = "http://schemas.android.com/tools"
ET.register_namespace("android", ANDROID_NS)
ET.register_namespace("tools", TOOLS_NS)

MANIFEST_PATH = Path("src-tauri/gen/android/app/src/main/AndroidManifest.xml")
RES_XML_DIR = Path("src-tauri/gen/android/app/src/main/res/xml")
JAVA_ROOT = Path("src-tauri/gen/android/app/src/main/java/org/intergalactic/radio")

PERMISSIONS = [
    "android.permission.INTERNET",
    "android.permission.FOREGROUND_SERVICE",
    "android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK",
    "android.permission.WAKE_LOCK",
    "android.permission.POST_NOTIFICATIONS",
]

NETWORK_SECURITY_CONFIG_XML = """<?xml version="1.0" encoding="utf-8"?>
<network-security-config>
    <base-config cleartextTrafficPermitted="false" />
    <domain-config cleartextTrafficPermitted="true">
        <domain includeSubdomains="false">127.0.0.1</domain>
        <domain includeSubdomains="false">localhost</domain>
    </domain-config>
</network-security-config>
"""

SERVICE_KT = """package org.intergalactic.radio

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.MediaPlayer
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.net.Uri
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

class RadioMediaService : Service() {
    companion object {
        private const val CHANNEL_ID = "intergalactic_playback"
        private const val NOTIF_ID = 1001

        private const val ACTION_PLAY = "org.intergalactic.radio.ACTION_PLAY"
        private const val ACTION_PAUSE = "org.intergalactic.radio.ACTION_PAUSE"
        private const val ACTION_NEXT = "org.intergalactic.radio.ACTION_NEXT"
        private const val ACTION_PREV = "org.intergalactic.radio.ACTION_PREV"

        @Volatile
        private var appContext: Context? = null

        @Volatile
        private var instance: RadioMediaService? = null

        private val lock = Any()
        private var mediaPlayer: MediaPlayer? = null
        private var isPrepared = false
        private var desiredPlaying = false
        private var currentVolume = 1.0f
        private val trackCompleted = AtomicBoolean(false)
        private val lastError = AtomicReference<String?>(null)
        private val pendingActions = ConcurrentLinkedQueue<Int>()
        private val pendingSeekMs = AtomicLong(-1L)

        @Volatile
        private var metaTitle: String = "Межгалактическое радио"

        @Volatile
        private var metaArtist: String = ""

        @Volatile
        private var metaDurationMs: Long = 0L

        @Volatile
        private var metaIsPlaying: Boolean = false

        @Volatile
        private var metaPosMs: Long = 0L

        @JvmStatic
        fun initAppContext(ctx: Context) {
            appContext = ctx.applicationContext
        }

        @JvmStatic
        fun openExternalUrl(url: String): Boolean {
            val ctx = appContext ?: return false
            return try {
                val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url))
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                ctx.startActivity(intent)
                true
            } catch (_: Throwable) {
                false
            }
        }

        @JvmStatic
        fun playUrl(url: String, volume: Float): Boolean {
            val ctx = appContext ?: return false
            currentVolume = volume.coerceIn(0f, 1f)
            trackCompleted.set(false)
            lastError.set(null)
            ensureServiceStarted(ctx)
            synchronized(lock) {
                try {
                    mediaPlayer?.let {
                        try {
                            it.stop()
                        } catch (_: Exception) {
                        }
                        it.release()
                    }
                    isPrepared = false
                    desiredPlaying = true
                    val player = MediaPlayer()
                    player.setAudioAttributes(
                        AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                            .build()
                    )
                    player.setWakeMode(ctx, PowerManager.PARTIAL_WAKE_LOCK)
                    player.setVolume(currentVolume, currentVolume)
                    player.setDataSource(url)
                    player.setOnPreparedListener { mp ->
                        synchronized(lock) {
                            if (mediaPlayer === mp) {
                                isPrepared = true
                                mp.setVolume(currentVolume, currentVolume)
                                if (desiredPlaying) {
                                    mp.start()
                                    metaIsPlaying = true
                                    instance?.requestAudioFocusAndStart()
                                } else {
                                    metaIsPlaying = false
                                }
                                instance?.refreshNotification()
                            }
                        }
                    }
                    player.setOnCompletionListener { mp ->
                        synchronized(lock) {
                            if (mediaPlayer === mp) {
                                isPrepared = false
                                desiredPlaying = false
                                metaIsPlaying = false
                                trackCompleted.set(true)
                                instance?.refreshNotification()
                            }
                        }
                    }
                    player.setOnErrorListener { mp, what, extra ->
                        synchronized(lock) {
                            if (mediaPlayer === mp) {
                                isPrepared = false
                                desiredPlaying = false
                                metaIsPlaying = false
                                lastError.set("MediaPlayer error what=$what extra=$extra")
                                instance?.refreshNotification()
                            }
                        }
                        true
                    }
                    mediaPlayer = player
                    player.prepareAsync()
                    return true
                } catch (err: Exception) {
                    lastError.set("MediaPlayer setup failed: ${err.message}")
                    return false
                }
            }
        }

        @JvmStatic
        fun pausePlayback() {
            synchronized(lock) {
                desiredPlaying = false
                val mp = mediaPlayer
                if (mp != null && isPrepared && mp.isPlaying) {
                    mp.pause()
                }
                metaIsPlaying = false
            }
            instance?.refreshNotification()
        }

        @JvmStatic
        fun resumePlayback() {
            synchronized(lock) {
                desiredPlaying = true
                val mp = mediaPlayer
                if (mp != null && isPrepared && !mp.isPlaying) {
                    instance?.requestAudioFocusAndStart()
                    mp.start()
                    metaIsPlaying = true
                }
            }
            instance?.refreshNotification()
        }

        @JvmStatic
        fun seekToMs(posMs: Long) {
            synchronized(lock) {
                val mp = mediaPlayer
                if (mp != null && isPrepared) {
                    val safe = posMs.coerceIn(0L, Int.MAX_VALUE.toLong()).toInt()
                    mp.seekTo(safe)
                    metaPosMs = safe.toLong()
                }
            }
            instance?.updateSessionMetadataAndState()
        }

        @JvmStatic
        fun setVolume(vol: Float) {
            val clamped = vol.coerceIn(0f, 1f)
            currentVolume = clamped
            synchronized(lock) {
                mediaPlayer?.setVolume(clamped, clamped)
            }
        }

        @JvmStatic
        fun stopPlayback() {
            synchronized(lock) {
                isPrepared = false
                desiredPlaying = false
                metaIsPlaying = false
                mediaPlayer?.let {
                    try {
                        it.stop()
                    } catch (_: Exception) {
                    }
                    it.release()
                }
                mediaPlayer = null
            }
            instance?.stopServiceForeground()
        }

        @JvmStatic
        fun getPositionMs(): Long {
            synchronized(lock) {
                val mp = mediaPlayer ?: return -1L
                if (!isPrepared) return -1L
                return try {
                    mp.currentPosition.toLong()
                } catch (_: Exception) {
                    -1L
                }
            }
        }

        @JvmStatic
        fun consumeCompleted(): Boolean = trackCompleted.getAndSet(false)

        @JvmStatic
        fun consumeError(): String = lastError.getAndSet(null) ?: ""

        @JvmStatic
        fun pollPendingAction(): Int = pendingActions.poll() ?: 0

        @JvmStatic
        fun pollPendingSeekMs(): Long = pendingSeekMs.getAndSet(-1L)

        @JvmStatic
        fun updateMetadata(
            title: String,
            artist: String,
            durationMs: Long,
            isPlaying: Boolean,
            posMs: Long
        ) {
            val nextTitle = if (title.isBlank()) "Межгалактическое радио" else title
            val notifChanged =
                nextTitle != metaTitle || artist != metaArtist || isPlaying != metaIsPlaying
            metaTitle = nextTitle
            metaArtist = artist
            metaDurationMs = durationMs.coerceAtLeast(0L)
            metaIsPlaying = isPlaying
            metaPosMs = posMs.coerceAtLeast(0L)
            appContext?.let { ctx ->
                if (isPlaying && instance == null) {
                    ensureServiceStarted(ctx)
                }
            }
            if (notifChanged) {
                instance?.refreshNotification()
            } else {
                instance?.updateSessionMetadataAndState()
            }
        }

        private fun ensureServiceStarted(ctx: Context) {
            val intent = Intent(ctx, RadioMediaService::class.java)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                ctx.startForegroundService(intent)
            } else {
                ctx.startService(intent)
            }
        }
    }

    private var mediaSession: MediaSession? = null
    private var audioManager: AudioManager? = null
    private var focusRequest: AudioFocusRequest? = null
    private var noisyReceiverRegistered = false

    private val noisyReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (AudioManager.ACTION_AUDIO_BECOMING_NOISY == intent?.action) {
                pendingActions.offer(2)
            }
        }
    }

    private val focusListener = AudioManager.OnAudioFocusChangeListener { change ->
        when (change) {
            AudioManager.AUDIOFOCUS_LOSS,
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> pendingActions.offer(2)
            AudioManager.AUDIOFOCUS_GAIN -> pendingActions.offer(1)
        }
    }

    override fun onCreate() {
        super.onCreate()
        instance = this
        appContext = applicationContext
        audioManager = getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        createNotificationChannel()
        initMediaSession()
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                registerReceiver(
                    noisyReceiver,
                    IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY),
                    Context.RECEIVER_NOT_EXPORTED
                )
            } else {
                registerReceiver(noisyReceiver, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
            }
            noisyReceiverRegistered = true
        } catch (_: Throwable) {
        }
        try {
            startForeground(NOTIF_ID, buildNotification())
        } catch (_: Throwable) {
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_PLAY -> pendingActions.offer(1)
            ACTION_PAUSE -> pendingActions.offer(2)
            ACTION_NEXT -> pendingActions.offer(4)
            ACTION_PREV -> pendingActions.offer(5)
        }
        try {
            startForeground(NOTIF_ID, buildNotification())
        } catch (_: Throwable) {
        }
        return START_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onDestroy() {
        synchronized(lock) {
            isPrepared = false
            desiredPlaying = false
            mediaPlayer?.let {
                try {
                    it.stop()
                } catch (_: Exception) {
                }
                it.release()
            }
            mediaPlayer = null
        }
        abandonAudioFocus()
        if (noisyReceiverRegistered) {
            try {
                unregisterReceiver(noisyReceiver)
            } catch (_: Throwable) {
            }
            noisyReceiverRegistered = false
        }
        mediaSession?.release()
        mediaSession = null
        instance = null
        super.onDestroy()
    }

    private fun stopServiceForeground() {
        abandonAudioFocus()
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                stopForeground(STOP_FOREGROUND_REMOVE)
            } else {
                @Suppress("DEPRECATION")
                stopForeground(true)
            }
            stopSelf()
        } catch (_: Throwable) {
        }
    }

    private fun abandonAudioFocus() {
        val am = audioManager ?: return
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                focusRequest?.let { am.abandonAudioFocusRequest(it) }
            } else {
                @Suppress("DEPRECATION")
                am.abandonAudioFocus(focusListener)
            }
        } catch (_: Throwable) {
        }
    }

    private fun initMediaSession() {
        val session = MediaSession(this, "IntergalacticRadio")
        session.setCallback(object : MediaSession.Callback() {
            override fun onPlay() {
                pendingActions.offer(1)
            }

            override fun onPause() {
                pendingActions.offer(2)
            }

            override fun onSkipToNext() {
                pendingActions.offer(4)
            }

            override fun onSkipToPrevious() {
                pendingActions.offer(5)
            }

            override fun onStop() {
                pendingActions.offer(6)
            }

            override fun onSeekTo(pos: Long) {
                pendingSeekMs.set(pos.coerceAtLeast(0L))
            }
        })
        session.isActive = true
        mediaSession = session
    }

    private fun requestAudioFocusAndStart() {
        val am = audioManager ?: return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val req = focusRequest ?: AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build()
                )
                .setOnAudioFocusChangeListener(focusListener)
                .build()
                .also { focusRequest = it }
            am.requestAudioFocus(req)
        } else {
            @Suppress("DEPRECATION")
            am.requestAudioFocus(focusListener, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN)
        }
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val mgr = getSystemService(NotificationManager::class.java)
            val chan = NotificationChannel(
                CHANNEL_ID,
                "Воспроизведение музыки",
                NotificationManager.IMPORTANCE_LOW
            )
            chan.setShowBadge(false)
            mgr?.createNotificationChannel(chan)
        }
    }

    private fun buildNotification(): Notification {
        updateSessionMetadataAndState()
        val openIntent = packageManager.getLaunchIntentForPackage(packageName)
        val contentPi = openIntent?.let {
            PendingIntent.getActivity(
                this,
                0,
                it,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
            )
        }

        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }

        val iconRes = applicationInfo.icon.takeIf { it != 0 }
            ?: android.R.drawable.ic_media_play

        builder
            .setSmallIcon(iconRes)
            .setContentTitle(metaTitle)
            .setContentText(if (metaArtist.isNotBlank()) metaArtist else "Межгалактическое радио")
            .setOngoing(metaIsPlaying)
            .addAction(
                Notification.Action.Builder(
                    android.graphics.drawable.Icon.createWithResource(
                        this,
                        android.R.drawable.ic_media_previous
                    ),
                    "Назад",
                    actionPendingIntent(ACTION_PREV, 1)
                ).build()
            )
            .addAction(
                if (metaIsPlaying) {
                    Notification.Action.Builder(
                        android.graphics.drawable.Icon.createWithResource(
                            this,
                            android.R.drawable.ic_media_pause
                        ),
                        "Пауза",
                        actionPendingIntent(ACTION_PAUSE, 2)
                    ).build()
                } else {
                    Notification.Action.Builder(
                        android.graphics.drawable.Icon.createWithResource(
                            this,
                            android.R.drawable.ic_media_play
                        ),
                        "Играть",
                        actionPendingIntent(ACTION_PLAY, 3)
                    ).build()
                }
            )
            .addAction(
                Notification.Action.Builder(
                    android.graphics.drawable.Icon.createWithResource(
                        this,
                        android.R.drawable.ic_media_next
                    ),
                    "Далее",
                    actionPendingIntent(ACTION_NEXT, 4)
                ).build()
            )
            .setStyle(
                Notification.MediaStyle()
                    .setMediaSession(mediaSession?.sessionToken)
                    .setShowActionsInCompactView(0, 1, 2)
            )

        if (contentPi != null) {
            builder.setContentIntent(contentPi)
        }

        return builder.build()
    }

    private fun actionPendingIntent(action: String, code: Int): PendingIntent {
        val intent = Intent(this, RadioMediaService::class.java).setAction(action)
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            PendingIntent.getForegroundService(this, code, intent, flags)
        } else {
            PendingIntent.getService(this, code, intent, flags)
        }
    }

    private fun updateSessionMetadataAndState() {
        val session = mediaSession ?: return
        val metadata = MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, metaTitle)
            .putString(MediaMetadata.METADATA_KEY_ARTIST, metaArtist)
            .putLong(MediaMetadata.METADATA_KEY_DURATION, metaDurationMs)
            .build()
        session.setMetadata(metadata)

        val pbState = if (metaIsPlaying) {
            PlaybackState.STATE_PLAYING
        } else {
            PlaybackState.STATE_PAUSED
        }
        val state = PlaybackState.Builder()
            .setActions(
                PlaybackState.ACTION_PLAY or
                    PlaybackState.ACTION_PAUSE or
                    PlaybackState.ACTION_PLAY_PAUSE or
                    PlaybackState.ACTION_SKIP_TO_NEXT or
                    PlaybackState.ACTION_SKIP_TO_PREVIOUS or
                    PlaybackState.ACTION_STOP or
                    PlaybackState.ACTION_SEEK_TO
            )
            .setState(pbState, metaPosMs, 1.0f)
            .build()
        session.setPlaybackState(state)
    }

    private fun refreshNotification() {
        try {
            val mgr = getSystemService(NotificationManager::class.java)
            mgr?.notify(NOTIF_ID, buildNotification())
        } catch (_: Throwable) {
        }
    }
}
"""


def write_network_security_config() -> None:
    RES_XML_DIR.mkdir(parents=True, exist_ok=True)
    (RES_XML_DIR / "network_security_config.xml").write_text(
        NETWORK_SECURITY_CONFIG_XML, encoding="utf-8"
    )


def patch_manifest() -> None:
    write_network_security_config()
    tree = ET.parse(MANIFEST_PATH)
    root = tree.getroot()
    existing_perms = {
        elem.attrib.get(f"{{{ANDROID_NS}}}name")
        for elem in root.findall("uses-permission")
    }
    for perm in PERMISSIONS:
        if perm not in existing_perms:
            el = ET.Element("uses-permission")
            el.set(f"{{{ANDROID_NS}}}name", perm)
            root.insert(0, el)

    app_el = root.find("application")
    if app_el is not None:
        app_el.attrib.pop(f"{{{ANDROID_NS}}}usesCleartextTraffic", None)
        app_el.set(
            f"{{{ANDROID_NS}}}networkSecurityConfig",
            "@xml/network_security_config",
        )
        services = {
            srv.attrib.get(f"{{{ANDROID_NS}}}name")
            for srv in app_el.findall("service")
        }
        if ".RadioMediaService" not in services:
            srv = ET.SubElement(app_el, "service")
            srv.set(f"{{{ANDROID_NS}}}name", ".RadioMediaService")
            srv.set(f"{{{ANDROID_NS}}}exported", "false")
            srv.set(f"{{{ANDROID_NS}}}foregroundServiceType", "mediaPlayback")

    tree.write(MANIFEST_PATH, encoding="utf-8", xml_declaration=True)


def patch_main_activity() -> None:
    JAVA_ROOT.mkdir(parents=True, exist_ok=True)
    (JAVA_ROOT / "RadioMediaService.kt").write_text(SERVICE_KT, encoding="utf-8")

    candidates = list(Path("src-tauri/gen/android/app/src/main/java").rglob("MainActivity.kt"))
    if not candidates:
        return
    main_kt = candidates[0]
    content = main_kt.read_text(encoding="utf-8")
    if "RadioMediaService.initAppContext" in content:
        return

    init_snippet = (
        "        try {\n"
        "            RadioMediaService.initAppContext(applicationContext)\n"
        "        } catch (_: Throwable) {\n"
        "        }\n"
    )

    if "fun onCreate(" in content:
        if "super.onCreate(" in content:
            patched = re.sub(
                r"(super\.onCreate\([^\n]*\)\s*\n)",
                r"\1" + init_snippet,
                content,
                count=1,
            )
        else:
            patched = re.sub(
                r"(fun onCreate\([^{]*\{\s*\n)",
                r"\1" + init_snippet,
                content,
                count=1,
            )
        main_kt.write_text(patched, encoding="utf-8")
        return

    on_create_block = (
        "    override fun onCreate(savedInstanceState: android.os.Bundle?) {\n"
        "        super.onCreate(savedInstanceState)\n"
        f"{init_snippet}"
        "    }\n"
    )

    # Case 1: `class MainActivity : TauriActivity() {}` (empty braces on one line)
    if re.search(r"class\s+MainActivity[^{]*\{\s*\}", content):
        patched = re.sub(
            r"(class\s+MainActivity[^{]*)\{\s*\}",
            r"\1{\n" + on_create_block + "}",
            content,
            count=1,
        )
        main_kt.write_text(patched, encoding="utf-8")
        return

    # Case 2: `class MainActivity : TauriActivity() {` (multiline body)
    if re.search(r"class\s+MainActivity[^{]*\{", content):
        patched = re.sub(
            r"(class\s+MainActivity[^{]*\{\s*\n?)",
            r"\1" + on_create_block,
            content,
            count=1,
        )
        main_kt.write_text(patched, encoding="utf-8")
        return

    # Case 3: `class MainActivity : TauriActivity()` (no class body braces at all)
    patched = re.sub(
        r"(class\s+MainActivity[^\n]*)",
        r"\1 {\n" + on_create_block + "}",
        content,
        count=1,
    )
    main_kt.write_text(patched, encoding="utf-8")


if __name__ == "__main__":
    patch_manifest()
    patch_main_activity()
    print("Configured Android background media playback service cleanly.")
