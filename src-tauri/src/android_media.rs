//! Native Android Foreground Service JNI bridge (`org.intergalactic.radio.RadioMediaService`).

use std::sync::OnceLock;

use jni::objects::{GlobalRef, JClass, JObject, JValue};
use jni::JavaVM;
use tracing::warn;

use crate::os_media::OsMediaAction;

struct AndroidMediaBridge {
    vm: JavaVM,
    service_class: GlobalRef,
}

static BRIDGE: OnceLock<AndroidMediaBridge> = OnceLock::new();

const SERVICE_CLASS_NAME: &str = "org.intergalactic.radio.RadioMediaService";

/// Caches the JVM and `RadioMediaService` class reference once from the Android UI thread.
pub fn init_bridge(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|webview| {
        webview.jni_handle().exec(|env, context, _wv| {
            let Ok(vm) = env.get_java_vm() else {
                warn!("failed to obtain JavaVM for Android media service");
                return;
            };
            let cls_ref = (|| -> Option<GlobalRef> {
                let loader = env
                    .call_method(&context, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
                    .ok()?
                    .l()
                    .ok()?;
                let jname = env.new_string(SERVICE_CLASS_NAME).ok()?;
                let loaded = env
                    .call_method(
                        &loader,
                        "loadClass",
                        "(Ljava/lang/String;)Ljava/lang/Class;",
                        &[JValue::Object(&jname)],
                    )
                    .ok()?
                    .l()
                    .ok()?;
                let cls = JClass::from(loaded);
                let _ = env.call_static_method(
                    &cls,
                    "initAppContext",
                    "(Landroid/content/Context;)V",
                    &[JValue::Object(&context)],
                );
                env.new_global_ref(cls).ok()
            })();

            if let Some(service_class) = cls_ref {
                let _ = BRIDGE.set(AndroidMediaBridge { vm, service_class });
            } else {
                warn!("failed to cache RadioMediaService Java class reference");
            }
        });
    });
}

fn with_service<R>(
    f: impl for<'a> FnOnce(&mut jni::JNIEnv<'a>, &JClass<'a>) -> Option<R>,
) -> Option<R> {
    let bridge = BRIDGE.get()?;
    let mut env = bridge.vm.attach_current_thread().ok()?;
    let local_obj = env.new_local_ref(&bridge.service_class).ok()?;
    let cls = JClass::from(local_obj);
    let _ = env.exception_clear();
    f(&mut env, &cls)
}

/// Starts or switches background Android `MediaPlayer` streaming from `url`.
pub fn play_url(url: &str, volume: f32) -> bool {
    with_service(|env, cls| {
        let j_url = env.new_string(url).ok()?;
        let ok = env
            .call_static_method(
                cls,
                "playUrl",
                "(Ljava/lang/String;F)Z",
                &[JValue::Object(&j_url), JValue::Float(volume)],
            )
            .ok()?
            .z()
            .ok()?;
        Some(ok)
    })
    .unwrap_or(false)
}

/// Pauses active Android background playback.
pub fn pause() {
    let _ = with_service(|env, cls| {
        env.call_static_method(cls, "pausePlayback", "()V", &[])
            .ok()?;
        Some(())
    });
}

/// Resumes paused Android background playback.
pub fn resume() {
    let _ = with_service(|env, cls| {
        env.call_static_method(cls, "resumePlayback", "()V", &[])
            .ok()?;
        Some(())
    });
}

/// Seeks active Android background playback to `position_ms`.
pub fn seek(position_ms: u64) {
    let pos_i64 = i64::try_from(position_ms).unwrap_or(i64::MAX);
    let _ = with_service(|env, cls| {
        env.call_static_method(cls, "seekToMs", "(J)V", &[JValue::Long(pos_i64)])
            .ok()?;
        Some(())
    });
}

/// Updates Android background player output volume (`0.0..=1.0`).
pub fn set_volume(volume: f32) {
    let _ = with_service(|env, cls| {
        env.call_static_method(cls, "setVolume", "(F)V", &[JValue::Float(volume)])
            .ok()?;
        Some(())
    });
}

/// Stops active Android background playback.
pub fn stop() {
    let _ = with_service(|env, cls| {
        env.call_static_method(cls, "stopPlayback", "()V", &[])
            .ok()?;
        Some(())
    });
}

/// Updates lock-screen `MediaSession` & notification metadata.
pub fn update_metadata(title: &str, artist: &str, duration_ms: u64, playing: bool, pos_ms: u64) {
    let dur_i64 = i64::try_from(duration_ms).unwrap_or(i64::MAX);
    let pos_i64 = i64::try_from(pos_ms).unwrap_or(i64::MAX);
    let _ = with_service(|env, cls| {
        let j_title = env.new_string(title).ok()?;
        let j_artist = env.new_string(artist).ok()?;
        let j_playing = u8::from(playing);
        env.call_static_method(
            cls,
            "updateMetadata",
            "(Ljava/lang/String;Ljava/lang/String;JZJ)V",
            &[
                JValue::Object(&j_title),
                JValue::Object(&j_artist),
                JValue::Long(dur_i64),
                JValue::Bool(j_playing),
                JValue::Long(pos_i64),
            ],
        )
        .ok()?;
        Some(())
    });
}

/// Returns current playback position in milliseconds, if active.
pub fn position_ms() -> Option<u64> {
    with_service(|env, cls| {
        let pos = env
            .call_static_method(cls, "getPositionMs", "()J", &[])
            .ok()?
            .j()
            .ok()?;
        u64::try_from(pos).ok()
    })
}

/// Returns `true` once when the current Android track completes.
pub fn consume_completed() -> bool {
    with_service(|env, cls| {
        env.call_static_method(cls, "consumeCompleted", "()Z", &[])
            .ok()?
            .z()
            .ok()
    })
    .unwrap_or(false)
}

/// Polls any pending media button / seek action triggered from Android notification or headset.
pub fn poll_action() -> Option<OsMediaAction> {
    with_service(|env, cls| {
        let seek_pos = env
            .call_static_method(cls, "pollPendingSeekMs", "()J", &[])
            .ok()?
            .j()
            .ok()?;
        if let Ok(ms) = u64::try_from(seek_pos) {
            return Some(OsMediaAction::SeekTo(ms));
        }

        let code = env
            .call_static_method(cls, "pollPendingAction", "()I", &[])
            .ok()?
            .i()
            .ok()?;
        match code {
            1 => Some(OsMediaAction::Play),
            2 => Some(OsMediaAction::Pause),
            3 => Some(OsMediaAction::Toggle),
            4 => Some(OsMediaAction::Next),
            5 => Some(OsMediaAction::Previous),
            6 => Some(OsMediaAction::Stop),
            _ => None,
        }
    })
}
