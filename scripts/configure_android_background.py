#!/usr/bin/env python3
"""Configures generated Tauri v2 Android project for background media playback."""

from pathlib import Path
import xml.etree.ElementTree as ET

ANDROID_NS = "http://schemas.android.com/apk/res/android"
ET.register_namespace("android", ANDROID_NS)

MANIFEST_PATH = Path("src-tauri/gen/android/app/src/main/AndroidManifest.xml")
JAVA_ROOT = Path("src-tauri/gen/android/app/src/main/java/org/intergalactic/radio")

PERMISSIONS = [
    "android.permission.INTERNET",
    "android.permission.FOREGROUND_SERVICE",
    "android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK",
    "android.permission.WAKE_LOCK",
    "android.permission.POST_NOTIFICATIONS",
]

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
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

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
        private var currentVolume = 1.0f
        private val trackCompleted = AtomicBoolean(false)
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
        fun playUrl(url: String, volume: Float): Boolean {
            val ctx = appContext ?: return false
            currentVolume = volume.coerceIn(0f, 1f)
            trackCompleted.set(false)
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
                                mp.start()
                                metaIsPlaying = true
                                instance?.requestAudioFocusAndStart()
                                instance?.refreshNotification()
                            }
                        }
                    }
                    player.setOnCompletionListener { mp ->
                        synchronized(lock) {
                            if (mediaPlayer === mp) {
                                isPrepared = false
                                metaIsPlaying = false
                                trackCompleted.set(true)
                                instance?.refreshNotification()
                            }
                        }
                    }
                    player.setOnErrorListener { mp, _, _ ->
                        synchronized(lock) {
                            if (mediaPlayer === mp) {
                                isPrepared = false
                                metaIsPlaying = false
                            }
                        }
                        true
                    }
                    mediaPlayer = player
                    player.prepareAsync()
                    return true
                } catch (_: Exception) {
                    return false
                }
            }
        }

        @JvmStatic
        fun pausePlayback() {
            synchronized(lock) {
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
                    val safe = posMs.coerceAtLeast(0L).toInt()
                    mp.seekTo(safe)
                    metaPosMs = safe.toLong()
                }
            }
            instance?.refreshNotification()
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
            instance?.refreshNotification()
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
            metaTitle = if (title.isBlank()) "Межгалактическое радио" else title
            metaArtist = artist
            metaDurationMs = durationMs.coerceAtLeast(0L)
            metaIsPlaying = isPlaying
            metaPosMs = posMs.coerceAtLeast(0L)
            appContext?.let { ctx ->
                if (isPlaying && instance == null) {
                    ensureServiceStarted(ctx)
                }
            }
            instance?.refreshNotification()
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
        audioManager = getSystemService(Context.AUDIO_SERVICE) as AudioManager
        createNotificationChannel()
        initMediaSession()
        registerReceiver(noisyReceiver, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
        noisyReceiverRegistered = true
        startForeground(NOTIF_ID, buildNotification())
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_PLAY -> pendingActions.offer(1)
            ACTION_PAUSE -> pendingActions.offer(2)
            ACTION_NEXT -> pendingActions.offer(4)
            ACTION_PREV -> pendingActions.offer(5)
        }
        startForeground(NOTIF_ID, buildNotification())
        return START_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onDestroy() {
        if (noisyReceiverRegistered) {
            unregisterReceiver(noisyReceiver)
            noisyReceiverRegistered = false
        }
        mediaSession?.release()
        mediaSession = null
        instance = null
        super.onDestroy()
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
        val contentPi = PendingIntent.getActivity(
            this,
            0,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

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
            .setContentIntent(contentPi)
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

        return builder.build()
    }

    private fun actionPendingIntent(action: String, code: Int): PendingIntent {
        val intent = Intent(this, RadioMediaService::class.java).setAction(action)
        return PendingIntent.getService(
            this,
            code,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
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
        val mgr = getSystemService(NotificationManager::class.java)
        mgr?.notify(NOTIF_ID, buildNotification())
    }
}
"""


def patch_manifest() -> None:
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
        app_el.set(f"{{{ANDROID_NS}}}usesCleartextTraffic", "true")
        for act in app_el.findall("activity"):
            if act.attrib.get(f"{{{ANDROID_NS}}}name") == ".MainActivity":
                act.set(f"{{{ANDROID_NS}}}launchMode", "singleTask")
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

    init_snippet = [
        "        RadioMediaService.initAppContext(applicationContext)",
        "        if (android.os.Build.VERSION.SDK_INT >= 33) {",
        "            val perm = android.Manifest.permission.POST_NOTIFICATIONS",
        "            if (checkSelfPermission(perm) != android.content.pm.PackageManager.PERMISSION_GRANTED) {",
        "                requestPermissions(arrayOf(perm), 2001)",
        "            }",
        "        }",
    ]

    lines = content.splitlines()
    out = []
    inserted = False
    if "fun onCreate(" in content:
        for line in lines:
            out.append(line)
            if not inserted and "super.onCreate(" in line:
                out.extend(init_snippet)
                inserted = True
        if not inserted:
            out = []
            for line in lines:
                out.append(line)
                if not inserted and "fun onCreate(" in line:
                    out.extend(init_snippet)
                    inserted = True
    else:
        for line in lines:
            out.append(line)
            if not inserted and line.strip().startswith("class MainActivity"):
                out.append("    override fun onCreate(savedInstanceState: android.os.Bundle?) {")
                out.append("        super.onCreate(savedInstanceState)")
                out.extend(init_snippet)
                out.append("    }")
                inserted = True
    main_kt.write_text("\n".join(out) + "\n", encoding="utf-8")


if __name__ == "__main__":
    patch_manifest()
    patch_main_activity()
    print("Configured Android background media playback service cleanly.")
