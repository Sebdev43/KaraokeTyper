//! From a shortcut edge to a recording session: the shared half of both listeners.
//!
//! The platform input layer (evdev on Linux, rdev elsewhere) turns key events into
//! [`KeyEvent`]s and hands them to [`feed_key`] on its own thread, so every edge is
//! timestamped as it happened. The [`Effect`]s the machine decides go through one
//! sequential executor ([`spawn_effect_executor`]): a stop pipeline (transcribe, paste)
//! always runs to completion before the next session starts, and the machine is told
//! when it drained — which is what lets a press made meanwhile start that session.

use crate::session_feedback::OverlayError;
use crate::shortcut_activation::{ActivationRules, Effect, KeyEvent, SharedMachine};
use crate::AppState;
use futures::FutureExt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc;

/// Where the executor's effects are queued.
pub(crate) type EffectQueue = mpsc::UnboundedSender<Effect>;

/// The activation settings, read for every event so a change applies at the next key.
fn activation_rules(app_handle: &AppHandle) -> ActivationRules {
    let state = app_handle.state::<AppState>();
    let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
    ActivationRules::from(&*config)
}

/// Hand one shortcut edge to the machine, right now, and queue what it decides.
/// Called from the input thread: the timestamp is the edge's own.
pub(crate) fn feed_key(
    app_handle: &AppHandle,
    machine: &SharedMachine,
    effects: &EffectQueue,
    event: KeyEvent,
) {
    let rules = activation_rules(app_handle);
    machine.on_key_into(event, rules, effects);
}

/// Escape pressed (any device): cancel the dictation in progress, if any.
///
/// The key is read passively, never grabbed: outside a dictation this is a no-op,
/// and during one the focused application still receives its Escape as well.
pub(crate) fn cancel_key(app_handle: &AppHandle, machine: &SharedMachine, effects: &EffectQueue) {
    let state = app_handle.state::<AppState>();
    let _ = machine.cancel_into(effects, &state.cancel_requested);
}

/// The listener's machine and effect queue, for the overlay's cancel button. The
/// latest listener to start wins: there is one live listener at a time.
static ACTIVE: std::sync::Mutex<Option<(SharedMachine, EffectQueue)>> = std::sync::Mutex::new(None);

/// The overlay's cancel button: the same as Escape on the active listener.
pub(crate) fn cancel_active(app_handle: &AppHandle) {
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some((machine, effects)) = active {
        cancel_key(app_handle, &machine, &effects);
    }
}

/// Run the machine's effects one after the other, each shielded from panics so the
/// shortcut cannot die with one session. Returns the queue to feed effects into.
pub(crate) fn spawn_effect_executor(app_handle: AppHandle, machine: SharedMachine) -> EffectQueue {
    let (tx, mut rx) = mpsc::unbounded_channel::<Effect>();
    let requeue = tx.clone();
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some((machine.clone(), tx.clone()));
    tauri::async_runtime::spawn(async move {
        while let Some(effect) = rx.recv().await {
            let ran = AssertUnwindSafe(run_effect(&app_handle, &machine, effect))
                .catch_unwind()
                .await;
            if ran.is_err() {
                crate::dev_log!("[SHORTCUT] {:?} panicked — session abandoned", effect);
                machine.on_start_failed();
                // The capture claim is taken before the stream is touched; a panic
                // between there and the stop would otherwise hold it until it ages
                // out, refusing every dictation in between.
                app_handle
                    .state::<AppState>()
                    .audio_capture
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .end_session();
                crate::hide_overlay_animated(&app_handle);
            }
            // The pipeline drained: a press remembered meanwhile starts the next session,
            // through the same guarded path as any other effect.
            if matches!(effect, Effect::StopRecording | Effect::Discard) {
                if let Some(next) = machine.on_processing_finished() {
                    let _ = requeue.send(next);
                }
            }
        }
    });
    tx
}

async fn run_effect(app_handle: &AppHandle, machine: &SharedMachine, effect: Effect) {
    match effect {
        Effect::StartRecording => begin_recording(app_handle, machine).await,
        Effect::StopRecording => run_stop_pipeline(app_handle).await,
        Effect::Discard => discard_recording(app_handle).await,
    }
}

/// Escape during a recording: stop the capture, drop the audio, back to idle.
async fn discard_recording(app_handle: &AppHandle) {
    let state = app_handle.state::<AppState>();
    let stop = {
        let capture = state
            .audio_capture
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The start failed before Escape was handled: it already released the
        // capture and put its error on the overlay, which must stay readable.
        if !capture.session_in_flight() {
            crate::dev_log!("[SHORTCUT] Escape after a failed start — nothing to discard");
            return;
        }
        capture.stop_recording()
    };
    if let Ok(handle) = stop {
        // The reply is awaited so the worker is idle before the next session; the
        // samples are dropped unread.
        let _ = tokio::task::spawn_blocking(move || handle.wait()).await;
    }
    crate::dev_log!("[SHORTCUT] Dictation cancelled — audio discarded");
    crate::emit_idle(app_handle, "Dictation cancelled");
    crate::flash_overlay_outcome(app_handle, "cancelled");
}

/// Add a finished dictation to the local history and tell Settings about it.
fn record_in_history(app_handle: &AppHandle, text: &str) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1_000.0)
        .unwrap_or(0.0);
    match app_handle.state::<AppState>().history.add(text, now_ms) {
        Ok(true) => {
            let _ = app_handle.emit("history-changed", ());
        }
        Ok(false) => {}
        Err(e) => crate::dev_log!("[HISTORY] Not saved: {}", e),
    }
}

/// Whether Escape asked the running pipeline to drop its result.
fn abort_requested(app_handle: &AppHandle) -> bool {
    app_handle
        .state::<AppState>()
        .cancel_requested
        .load(Ordering::SeqCst)
}

async fn begin_recording(app_handle: &AppHandle, machine: &SharedMachine) {
    let state = app_handle.state::<AppState>();
    let t0 = state.mark_session_start();
    // A new session: an Escape aimed at the previous one no longer applies.
    state.cancel_requested.store(false, Ordering::SeqCst);
    crate::dev_log!("[TIMING] ========== RECORDING SESSION START ==========");

    // Shown on the press itself, as "starting": "listening" follows once the mic
    // delivers (`overlay_mic_live`), which can take a second on a cold stream.
    crate::show_overlay_with_state(app_handle, "starting");
    crate::dev_log!("[TIMING] T+{}ms: overlay shown", t0.elapsed().as_millis());

    match crate::do_start_recording(app_handle.clone(), &state).await {
        Ok(_) => crate::dev_log!(
            "[TIMING] T+{}ms: do_start_recording() returned OK",
            t0.elapsed().as_millis()
        ),
        Err(e) => {
            crate::dev_log!(
                "[TIMING] T+{}ms: do_start_recording() FAILED: {}",
                t0.elapsed().as_millis(),
                e
            );
            machine.on_start_failed();
            // A stop that landed before the mic delivered, or a second start racing
            // a live one: not a failure the user has to act on.
            if e.starts_with("Recording stopped before") || e.contains("already in flight") {
                crate::hide_overlay_animated(app_handle);
            } else {
                crate::show_overlay_error(app_handle, OverlayError::from_pipeline(&e));
            }
        }
    }
}

/// Stop the capture, transcribe, paste. Overlay handling included.
async fn run_stop_pipeline(app_handle: &AppHandle) {
    let state = app_handle.state::<AppState>();
    let t0 = state.session_start();
    // The stop effect runs as soon as the release is decided: this is "release".
    let released_at = std::time::Instant::now();
    crate::dev_log!(
        "[TIMING] T+{}ms: recording STOP — calling do_stop_recording()",
        t0.elapsed().as_millis()
    );
    crate::show_overlay_with_state(app_handle, "processing");

    let transcription = match crate::do_stop_recording(app_handle.clone(), &state).await {
        Ok(text) if !text.is_empty() => text,
        Ok(_) => {
            crate::dev_log!(
                "[TIMING] T+{}ms: no speech detected",
                t0.elapsed().as_millis()
            );
            crate::hide_overlay_animated(app_handle);
            return;
        }
        Err(e) => {
            crate::dev_log!(
                "[TIMING] T+{}ms: stop_recording FAILED: {}",
                t0.elapsed().as_millis(),
                e
            );
            crate::show_overlay_error(app_handle, OverlayError::from_pipeline(&e));
            return;
        }
    };
    crate::dev_log!(
        "[TIMING] T+{}ms: transcription complete: '{}'",
        t0.elapsed().as_millis(),
        transcription
    );
    if abort_requested(app_handle) {
        crate::dev_log!("[SHORTCUT] Dictation cancelled during processing — not typed");
        crate::emit_idle(app_handle, "Dictation cancelled");
        crate::flash_overlay_outcome(app_handle, "cancelled");
        return;
    }

    // Kept before pasting: a paste that fails must not take the text with it.
    record_in_history(app_handle, &transcription);

    // Linux hides the overlay before pasting: RustDesk and other remote desktops need
    // unambiguous focus. Elsewhere the target keeps focus while the overlay is up, so
    // pasting first loses no characters (as Handy does).
    let hide_before_paste = cfg!(target_os = "linux");
    if hide_before_paste {
        crate::hide_overlay_now(app_handle);
    }

    // Wait 300ms for physical hotkey keys (Ctrl+Space) to fully release before sending
    // the paste keystroke. Prevents modifier interference: without this, xdotool
    // --clearmodifiers sees Ctrl as held → first char typed as Ctrl+L (eaten by terminal).
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Escape is still honoured up to the paste itself (the text stays in history).
    if abort_requested(app_handle) {
        crate::dev_log!("[SHORTCUT] Dictation cancelled before the paste — not typed");
        crate::emit_idle(app_handle, "Dictation cancelled");
        crate::flash_overlay_outcome(app_handle, "cancelled");
        return;
    }

    crate::dev_log!("[TIMING] T+{}ms: pasting text", t0.elapsed().as_millis());
    let settings = state.paste_settings();
    let limit = typing_timeout(transcription.chars().count(), settings.key_delay_ms);
    // Bounded: a wedged paste tool (xdotool waiting on a display) must not keep the
    // shortcut machine in Processing for good.
    let pasted = crate::with_deadline(
        "Typing",
        limit,
        crate::do_type_text(transcription, app_handle, settings),
    )
    .await;
    match pasted {
        Ok(()) => {
            // Shown after the paste on every platform: the text is already in place,
            // and the window never takes the focus.
            crate::flash_overlay_outcome(app_handle, "done");
            let latency = u32::try_from(released_at.elapsed().as_millis()).unwrap_or(u32::MAX);
            state
                .last_latency_ms
                .store(latency.max(1), Ordering::Relaxed);
            // The idle status went out before the paste: Settings re-reads on this.
            let _ = app_handle.emit("latency-measured", latency);
            crate::dev_log!(
                "[TIMING] T+{}ms: ========== SESSION COMPLETE ({} ms after release) ==========",
                t0.elapsed().as_millis(),
                latency
            );
        }
        Err(e) => {
            crate::dev_log!(
                "[TIMING] T+{}ms: paste FAILED: {}",
                t0.elapsed().as_millis(),
                e
            );
            crate::show_overlay_error(app_handle, OverlayError::TypingFailed);
        }
    }
}

/// Upper bound on pasting `chars` characters: a fixed allowance for the paste tool
/// plus twice the per-key delay, for the typing fallback.
fn typing_timeout(chars: usize, key_delay_ms: u32) -> Duration {
    let per_key = u64::from(key_delay_ms).saturating_mul(2);
    Duration::from_secs(15) + Duration::from_millis(per_key.saturating_mul(chars as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_timeout_grows_with_the_text_and_stays_finite() {
        assert_eq!(typing_timeout(0, 10), Duration::from_secs(15));
        assert_eq!(typing_timeout(1_000, 10), Duration::from_secs(35));
        assert!(typing_timeout(usize::MAX, u32::MAX) >= Duration::from_secs(15));
    }
}
