//! Audio capture module - CPAL (cross-platform)
//!
//! Uses CPAL for audio capture on all platforms:
//! - Linux: ALSA backend (transparent PipeWire support via pipewire-alsa)
//! - Windows: WASAPI backend
//! - macOS: CoreAudio backend
//!
//! Architecture (worker thread — inspired by Handy):
//! - `open()` spawns a worker thread that builds the CPAL stream and starts it playing.
//!   Audio samples flow continuously through a wait-free SPSC ring (`rtrb`) into the
//!   worker; commands go through an mpsc channel.
//! - `start_recording()` sends `Cmd::Start` — the worker clears its buffer and begins
//!   accumulating samples. This is instant regardless of stream state.
//! - `stop_recording()` sends `Cmd::Stop` — the worker drains remaining samples,
//!   runs VAD flush, and returns the buffer via a reply channel.
//! - `close()` sends `Cmd::Shutdown` and joins the worker thread.
//! - The worker releases a dead stream on its own: a playing input stream delivers
//!   continuously, so a long gap without samples while idle means the device is gone
//!   (cpal may or may not have reported it). The next `open_stream()` rebuilds it.
//!
//! This architecture eliminates PTT race conditions: commands are queued and processed
//! only after the stream is fully open, because `run_worker()` only starts its loop
//! after `stream.play()` succeeds.

use crate::resampler::AudioResampler;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rtrb::{Consumer, RingBuffer};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Pre-roll duration: audio captured *before* the user presses PTT is prepended
/// to the recording so the first syllable of the phrase isn't lost to the
/// reaction-time gap between speaking and pressing the hotkey.
/// 500 ms @ 16 kHz = 8000 samples (comparable to Handy's 450 ms prefill).
const PRE_ROLL_MS: usize = 500;

use crate::vad::{SmoothedVad, VadFrame, VoiceActivityDetector, SILERO_FRAME_SAMPLES};

// ── Commands processed by the worker thread ──────────────────────────────────

enum Cmd {
    /// Begin a dictation. The sender fires once, on the first real sample captured
    /// for it: "the stream is playing" is not "the mic is live" (Bluetooth and some
    /// USB devices take seconds to deliver their first callback).
    Start(mpsc::Sender<()>),
    Stop(mpsc::Sender<Vec<f32>>),
    Shutdown,
}

// ── Scope guard (RAII cleanup on drop, including panic unwind) ────────────────

struct ScopeGuard<T, F: FnOnce(T)> {
    value: Option<T>,
    f: Option<F>,
}

impl<T, F: FnOnce(T)> Drop for ScopeGuard<T, F> {
    fn drop(&mut self) {
        if let (Some(v), Some(f)) = (self.value.take(), self.f.take()) {
            f(v);
        }
    }
}

fn scopeguard<T, F: FnOnce(T)>(value: T, f: F) -> ScopeGuard<T, F> {
    ScopeGuard {
        value: Some(value),
        f: Some(f),
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────────

/// Validate device names to prevent command injection via pactl
#[cfg(target_os = "linux")]
fn is_valid_device_name(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_alphanumeric() || "_.:-,=".contains(c))
}

/// Gap without samples after which an idle worker gives its stream up: a playing input
/// stream delivers continuously (silence included), so this long a gap means the device
/// is gone — on PipeWire a lost device stalls the ALSA plugin without any error callback.
const STALLED_STREAM_TIMEOUT: Duration = Duration::from_secs(3);

/// Longest a dictation can plausibly hold the capture. Past this, a claim left
/// behind by a caller that never stopped is taken over rather than blocking
/// every later dictation.
pub(crate) const MAX_DICTATION: Duration = Duration::from_secs(600);

/// Same, before the first sample ever arrived: some devices (Bluetooth HFP) take a few
/// seconds to start delivering, and giving up early would waste the warm-up open.
pub(crate) const STARTUP_STREAM_TIMEOUT: Duration = Duration::from_secs(10);

/// Idle time after a dictation before a Bluetooth stream is released (hands the
/// headset back to its high-quality profile). Long enough that dictations in a row
/// stay warm: reopening a Bluetooth input costs seconds.
const BT_IDLE_CLOSE: Duration = Duration::from_secs(60);

/// Grace a `Cmd::Stop` gives a stream that delivered nothing this session yet.
///
/// A stream that never delivered is still opening (ALSA/Bluetooth take 2 s+), so it
/// gets the whole startup allowance; a warm one only needs to flush its last chunk.
fn stop_grace(ever_received: bool) -> Duration {
    if ever_received {
        Duration::from_millis(500)
    } else {
        STARTUP_STREAM_TIMEOUT
    }
}

/// How long `StopHandle::wait` waits for the worker: the longest grace plus slack.
const STOP_REPLY_TIMEOUT: Duration = Duration::from_secs(15);

/// What the worker needs from its owner besides audio and commands.
struct WorkerOptions {
    /// While set, recorded samples are dropped (the start beep is playing).
    suppress: Arc<AtomicBool>,
    /// Release the device after this long idle following a dictation.
    idle_close: Option<Duration>,
    /// Display level (0..=1, `f32` bits) of the last chunk recorded; 0 when idle.
    level: Arc<AtomicU32>,
    /// Peak amplitude (`f32` bits) the device delivered this dictation, before the
    /// VAD; [`NO_PEAK`] until it delivers anything. See [`is_digital_silence`].
    peak: Arc<AtomicU32>,
}

/// `peak` before the device has delivered a single sample this dictation.
const NO_PEAK: u32 = 0xBF80_0000; // -1.0_f32

/// Below one step of 16-bit PCM: no real microphone, however quiet the room,
/// stays under it for a whole dictation. Only a muted input or a source that
/// sends zeros (wrong default device, privacy switch) does.
const DIGITAL_SILENCE_PEAK: f32 = 1.0 / 32_768.0;

/// Whether a dictation's input was digital silence: samples arrived, and none rose
/// above one 16-bit step. `None` (nothing arrived) is a different failure — the
/// stream never delivered — and is not reported as a silent microphone.
#[must_use]
pub fn is_digital_silence(peak: Option<f32>) -> bool {
    peak.is_some_and(|p| p < DIGITAL_SILENCE_PEAK)
}

/// Payload of the `mic-silent` event, emitted when a dictation's input was
/// digital silence (see [`is_digital_silence`]). The dictation then ends with the
/// usual "no audio" error; this event says why.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct MicSilentEvent {
    /// Length of the silent capture, in seconds.
    pub duration_secs: f32,
}

/// Raise `peak` to the loudest sample of `samples`.
fn note_peak(peak: &AtomicU32, samples: &[f32]) {
    if samples.is_empty() {
        return;
    }
    let loudest = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    // Only the worker writes it, so a plain load/store pair cannot lose an update.
    // NO_PEAK reads as -1.0, below any real peak.
    if loudest > f32::from_bits(peak.load(Ordering::Relaxed)) {
        peak.store(loudest.to_bits(), Ordering::Relaxed);
    }
}

/// Root mean square of `samples`; 0 for an empty slice.
#[must_use]
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    (sum / samples.len() as f32).sqrt()
}

/// Level floor of the meter: anything quieter reads as silence.
const LEVEL_FLOOR_DB: f32 = -60.0;

/// Map an RMS amplitude to a 0..=1 meter position on a log (dB) scale, so speech
/// at a normal distance fills the bars instead of barely moving them.
#[must_use]
pub fn display_level(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db - LEVEL_FLOOR_DB) / -LEVEL_FLOOR_DB).clamp(0.0, 1.0)
}

/// Seconds of device-rate audio the ring between the cpal callback and the worker can
/// hold before the callback starts dropping samples: allocated once, under a megabyte
/// at 48 kHz, and more than any worker hiccup should need.
///
/// Dropping is the right failure: the alternative in a real-time callback is blocking,
/// which does not make the audio arrive, it makes the *device* glitch as well.
const AUDIO_RING_SECONDS: usize = 4;

/// Device-rate samples the ring holds.
fn ring_capacity(sample_rate: u32) -> usize {
    sample_rate as usize * AUDIO_RING_SECONDS
}

/// Whether a dictation about to start needs a fresh worker.
///
/// Callers must hold a session claim before asking: reopening tears the current
/// worker down, and doing that under a live dictation throws its buffer away.
/// A device that changed while a dictation was running is picked up here, which
/// is why the settings window is allowed to defer the switch instead of forcing it.
#[must_use]
pub fn needs_reopen(
    worker_alive: bool,
    stream_failed: bool,
    opened_device: Option<&str>,
    wanted_device: Option<&str>,
    preferred_back: bool,
) -> bool {
    !worker_alive || stream_failed || opened_device != wanted_device || preferred_back
}

/// What the UI is told about the microphone the worker opened (`audio-device` event).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeviceNotice {
    /// The preferred device is missing: `using` stands in for it.
    Fallback { wanted: String, using: String },
    /// No microphone could be opened at all.
    NoMicrophone,
    /// Back on the preferred device after a fallback.
    Restored,
}

/// What a freshly resolved worker reports, given the preference the previous worker
/// stood in for. Edge-triggered so a respawn on the same stand-in (idle close, stream
/// error) does not repeat the notice, while a switch to another missing device does.
fn device_notice(
    was_fallback_for: Option<&str>,
    fallback_from: Option<&str>,
    using: impl FnOnce() -> String,
) -> Option<DeviceNotice> {
    match (fallback_from, was_fallback_for) {
        (Some(wanted), previous) if previous != Some(wanted) => Some(DeviceNotice::Fallback {
            wanted: wanted.to_owned(),
            using: using(),
        }),
        (None, Some(_)) => Some(DeviceNotice::Restored),
        _ => None,
    }
}

pub type DeviceNotifier = Arc<dyn Fn(DeviceNotice) + Send + Sync>;

/// How long the worker waits for a command before draining the ring again — the upper
/// bound on how long fresh audio waits before the worker sees it.
const RING_POLL_INTERVAL: Duration = Duration::from_millis(10);

// ── Public API ───────────────────────────────────────────────────────────────

/// Audio capture using a dedicated worker thread.
///
/// The worker owns the CPAL stream and processes samples continuously.
/// Commands (`Start`/`Stop`/`Shutdown`) are sent via an mpsc channel.
pub struct AudioCapture {
    target_sample_rate: u32,
    cmd_tx: Option<mpsc::Sender<Cmd>>,
    worker_handle: Option<std::thread::JoinHandle<()>>,
    /// VAD engine — shared with the worker via Arc<Mutex<>>
    vad: Arc<Mutex<Option<SmoothedVad>>>,
    /// Whether the worker is currently open (stream active)
    is_open: Arc<AtomicBool>,
    /// Set by cpal's error callback, cleared by the next data callback and by
    /// `close_stream()`: `true` means cpal reported an error and no audio has arrived
    /// since. Lets `stream_failed()` report the loss at once, before the worker
    /// notices the gap itself.
    stream_error: Arc<AtomicBool>,
    /// When a dictation was claimed, `None` when none is in flight. Without the
    /// claim, a second start walks the reopen path in `do_start_recording` and
    /// `close_stream()` kills the worker mid-dictation, buffer and all — the
    /// recording silently loses everything said so far. Handy guards the same
    /// way, one layer up: any start outside `RecordingState::Idle` is refused.
    ///
    /// The timestamp is what keeps a caller that dies before stopping (a reloaded
    /// webview, a panic between start and stop) from refusing every later
    /// dictation: past `MAX_DICTATION`, the next start takes the claim over.
    session_claimed_at: Mutex<Option<Instant>>,
    /// The device the live worker was opened on, so a device change that had to
    /// wait for a dictation to end is picked up at the next one.
    opened_device: Mutex<Option<String>>,
    /// Set while the start beep plays: the worker drops what it records meanwhile,
    /// so the beep never reaches the transcription.
    suppress: Arc<AtomicBool>,
    /// Meter level published by the worker while recording (see `level`).
    level: Arc<AtomicU32>,
    /// Peak of the dictation in progress or just ended (see `session_peak`).
    peak: Arc<AtomicU32>,
    /// Whether the live worker runs on a stand-in because the preferred device was
    /// missing when it opened (the preference it stands in for): the next dictation
    /// reopens once that device is back.
    fallback_for: Arc<Mutex<Option<String>>>,
    /// Whether the preferred device was listed at the last check made while on a
    /// fallback, so only its return (absent, then present) triggers a reopen.
    preferred_seen: Arc<AtomicBool>,
    /// Told when the worker falls back from, or returns to, the preferred device.
    device_notifier: Option<DeviceNotifier>,
}

impl AudioCapture {
    pub fn new(target_sample_rate: u32) -> Self {
        Self {
            target_sample_rate,
            cmd_tx: None,
            worker_handle: None,
            vad: Arc::new(Mutex::new(None)),
            is_open: Arc::new(AtomicBool::new(false)),
            stream_error: Arc::new(AtomicBool::new(false)),
            session_claimed_at: Mutex::new(None),
            opened_device: Mutex::new(None),
            suppress: Arc::new(AtomicBool::new(false)),
            level: Arc::new(AtomicU32::new(0)),
            peak: Arc::new(AtomicU32::new(NO_PEAK)),
            fallback_for: Arc::new(Mutex::new(None)),
            preferred_seen: Arc::new(AtomicBool::new(false)),
            device_notifier: None,
        }
    }

    /// Loudest sample the device delivered during the last dictation, before the
    /// VAD; `None` when it delivered nothing. Read after `stop_recording`.
    #[must_use]
    pub fn session_peak(&self) -> Option<f32> {
        let bits = self.peak.load(Ordering::Relaxed);
        (bits != NO_PEAK).then(|| f32::from_bits(bits))
    }

    /// The live input level (0..=1) of the dictation in progress; 0 when idle.
    #[must_use]
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Set the Voice Activity Detection engine.
    pub fn set_vad(&self, vad: SmoothedVad) {
        *self.vad.lock().unwrap() = Some(vad);
    }

    /// Whether a worker thread exists and is still running.
    ///
    /// This is the honest test for "someone may be capturing", and `is_open` is
    /// not: the worker only raises `is_open` once `stream.play()` returns, after
    /// device enumeration (1-2 s on ALSA). For that whole window a worker exists
    /// with a `Cmd::Start` already queued while `is_open` is still false.
    #[must_use]
    pub fn worker_alive(&self) -> bool {
        self.worker_handle
            .as_ref()
            .is_some_and(|h| !h.is_finished())
    }

    /// Claim the capture for one dictation, before anything touches the stream.
    ///
    /// `Err` when a dictation is already in flight: the caller must then leave the
    /// stream alone rather than reopen it under a live capture. A claim is taken
    /// over when no worker can be holding it any more, or when it is older than
    /// any plausible dictation — a caller that died before stopping must not
    /// refuse recording for the rest of the session.
    pub fn try_begin_session(&mut self) -> Result<(), String> {
        let mut claimed = self
            .session_claimed_at
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match *claimed {
            Some(_) if !self.worker_alive() => {
                crate::dev_log!("[AUDIO] Stale session claim taken over: no worker is running");
            }
            Some(since) if since.elapsed() > MAX_DICTATION => {
                crate::dev_log!(
                    "[AUDIO] Stale session claim taken over: {}s old, past the {}s ceiling",
                    since.elapsed().as_secs(),
                    MAX_DICTATION.as_secs()
                );
            }
            Some(_) => return Err("a recording is already in flight".to_string()),
            None => {}
        }
        *claimed = Some(Instant::now());
        Ok(())
    }

    /// Whether a dictation currently holds the capture.
    #[must_use]
    pub fn session_in_flight(&self) -> bool {
        self.session_claimed_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Report device fallbacks (and a missing microphone) to `notify`.
    pub fn set_device_notifier(&mut self, notify: DeviceNotifier) {
        self.device_notifier = Some(notify);
    }

    /// Whether the live worker stands in for a preferred device that was missing.
    #[must_use]
    pub fn on_fallback(&self) -> bool {
        self.fallback_for
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Whether the preferred device just came back, given whether it is listed now.
    /// Edge-triggered: a device listed but not openable is retried only once it has
    /// disappeared and come back, never on every dictation.
    #[must_use]
    pub fn preferred_returned(&self, present_now: bool) -> bool {
        self.on_fallback()
            && !self.preferred_seen.swap(present_now, Ordering::SeqCst)
            && present_now
    }

    /// The device the current worker was opened on.
    #[must_use]
    pub fn opened_device(&self) -> Option<String> {
        self.opened_device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Release the claim taken by `try_begin_session`. Idempotent.
    pub fn end_session(&self) {
        *self
            .session_claimed_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Whether cpal reported an error and no audio has arrived since.
    ///
    /// Deliberately not "is the stream open": a worker that has not reached
    /// `stream.play()` yet is still the owner of the queued dictation, and tearing
    /// it down to open another one costs the first seconds of speech. Only a
    /// reported failure justifies a respawn before the worker gives up on its own.
    #[must_use]
    pub fn stream_failed(&self) -> bool {
        self.stream_error.load(Ordering::SeqCst)
    }

    /// Open the audio stream for a device.
    ///
    /// Spawns a worker thread that:
    /// 1. Resolves the CPAL device (slow for ALSA — ~1-2s for enumeration)
    /// 2. Builds and starts the input stream
    /// 3. Runs the worker loop processing samples and commands
    ///
    /// Device matching:
    /// - `None`, `"pipewire"`, `"default"`, `""` → system default (fast, no enumeration)
    /// - `"plughw:CARD=..."` → ALSA hardware device (direct CPAL open)
    /// - PipeWire source name (bluez, alsa_input, etc.) → route via pactl + CPAL default
    pub fn open_stream(&mut self, device_name: Option<&str>) -> Result<(), String> {
        // Close any existing worker first
        self.close_stream();
        *self.opened_device.lock().unwrap_or_else(|e| e.into_inner()) =
            device_name.map(str::to_owned);

        // Bluetooth inputs are released after a while idle. The worker decides it
        // itself, between commands, so a Start can never race the close.
        let is_bt = device_name.is_some_and(|n| n.starts_with("bluez_input."));
        let options = WorkerOptions {
            suppress: Arc::clone(&self.suppress),
            idle_close: is_bt.then_some(BT_IDLE_CLOSE),
            level: Arc::clone(&self.level),
            peak: Arc::clone(&self.peak),
        };

        let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();

        let target_rate = self.target_sample_rate;
        let vad = Arc::clone(&self.vad);
        let is_open = Arc::clone(&self.is_open);
        let stream_error = Arc::clone(&self.stream_error);
        let device_name_owned = device_name.map(|s| s.to_string());
        let fallback_for = Arc::clone(&self.fallback_for);
        // What the worker being replaced stood in for: the UI was told then, a
        // respawn on the same stand-in must not repeat the notice.
        let was_fallback_for = fallback_for
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let preferred_seen = Arc::clone(&self.preferred_seen);
        let notifier = self.device_notifier.clone();

        let worker = std::thread::spawn(move || {
            // Guard: ensure is_open is always set to false on exit (normal or panic)
            let _guard = scopeguard(Arc::clone(&is_open), |flag| {
                flag.store(false, Ordering::SeqCst);
                crate::dev_log!("[AUDIO/WORKER] Worker thread exited, stream released");
            });

            // ── Step 1: Resolve device (can be slow for ALSA) ──
            let device = match resolve_device(device_name_owned.as_deref()) {
                Ok(resolved) => {
                    if let Some(wanted) = &resolved.fallback_from {
                        // Listed but not openable (busy, A2DP-only headset) counts as
                        // seen: only a later disappear-and-return triggers a retry.
                        // Stored before the fallback is published, so a start in
                        // between never reads a stale `preferred_seen`.
                        preferred_seen
                            .store(preferred_device_present(Some(wanted)), Ordering::SeqCst);
                    }
                    *fallback_for.lock().unwrap_or_else(|e| e.into_inner()) =
                        resolved.fallback_from.clone();
                    let notice = device_notice(
                        was_fallback_for.as_deref(),
                        resolved.fallback_from.as_deref(),
                        || resolved.device.name().unwrap_or_else(|_| "unknown".into()),
                    );
                    if let (Some(notify), Some(notice)) = (&notifier, notice) {
                        notify(notice);
                    }
                    resolved.device
                }
                Err(e) => {
                    crate::dev_log!("[AUDIO/WORKER] Failed to resolve device: {}", e);
                    if let Some(notify) = &notifier {
                        notify(DeviceNotice::NoMicrophone);
                    }
                    return;
                }
            };

            let device_display = device.name().unwrap_or_else(|_| "unknown".to_string());
            crate::dev_log!("[AUDIO/WORKER] Selected device: {}", device_display);

            // ── Step 2: Negotiate config and build stream ──
            let (config, actual_rate) = match negotiate_config(&device, target_rate) {
                Ok(c) => c,
                Err(e) => {
                    crate::dev_log!("[AUDIO/WORKER] Config negotiation failed: {}", e);
                    return;
                }
            };

            crate::dev_log!(
                "[AUDIO/WORKER] Stream config: {}ch, {}Hz (target: {}Hz)",
                config.channels,
                actual_rate,
                target_rate
            );

            // Rate conversion happens on the worker, where it can take as long as it
            // needs and keep state across callbacks. The callback only copies samples
            // into a wait-free ring and bumps a counter: no allocation, no lock, no
            // syscall, no log on the audio thread — the worker reports the overruns.
            let (mut producer, consumer) = RingBuffer::<f32>::new(ring_capacity(actual_rate));
            let overrun = Arc::new(AtomicU64::new(0));
            let overrun_data = Arc::clone(&overrun);
            let stream_error_data = Arc::clone(&stream_error);
            let stream = match device.build_input_stream(
                &config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    // Audio is flowing, so whatever cpal reported was transient (ALSA
                    // reports an overrun it hits mid-read, then recovers by itself).
                    stream_error_data.store(false, Ordering::SeqCst);
                    // Never block here: waiting for a slow worker would add a device-level
                    // glitch on top of the backlog it was waiting on. Whatever does not
                    // fit is dropped and counted.
                    let (_, dropped) = producer.push_partial_slice(data);
                    if !dropped.is_empty() {
                        overrun_data.fetch_add(dropped.len() as u64, Ordering::Relaxed);
                    }
                },
                move |err| {
                    crate::dev_log!("[AUDIO/WORKER] Stream error: {}", err);
                    stream_error.store(true, Ordering::SeqCst);
                },
                None,
            ) {
                Ok(s) => s,
                Err(e) => {
                    crate::dev_log!("[AUDIO/WORKER] Failed to build stream: {}", e);
                    return;
                }
            };

            // ── Step 3: Start playing (mic is ON, samples flow) ──
            if let Err(e) = stream.play() {
                crate::dev_log!("[AUDIO/WORKER] Failed to play stream: {}", e);
                return;
            }

            is_open.store(true, Ordering::SeqCst);
            crate::dev_log!(
                "[AUDIO/WORKER] Stream opened and playing at {}Hz from '{}'",
                actual_rate,
                device_display
            );

            // ── Step 4: Worker loop — process samples + commands ──
            run_worker(
                vad,
                consumer,
                overrun,
                cmd_rx,
                actual_rate,
                target_rate,
                &options,
            );

            // The worker no longer accepts commands: say so before the stream teardown
            // below, so a PTT cannot land in between. (_guard repeats it on any exit,
            // including a panic unwind.)
            is_open.store(false, Ordering::SeqCst);
        });

        self.cmd_tx = Some(cmd_tx);
        self.worker_handle = Some(worker);

        // Note: we return immediately. The worker thread opens the device asynchronously.
        // Commands sent before the worker loop starts are queued in the mpsc channel and
        // processed as soon as the stream is ready. This eliminates the race condition.
        Ok(())
    }

    /// Close the audio stream and release the device.
    pub fn close_stream(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(Cmd::Shutdown);
        }
        if let Some(h) = self.worker_handle.take() {
            if let Err(panic_payload) = h.join() {
                crate::dev_log!(
                    "[AUDIO/WORKER] Worker thread panicked: {:?}",
                    panic_payload
                        .downcast_ref::<&str>()
                        .unwrap_or(&"unknown panic")
                );
            }
        }
        self.is_open.store(false, Ordering::SeqCst);
        // Joined above: no callback of that stream can set this again.
        self.stream_error.store(false, Ordering::SeqCst);
        // The worker that owned the dictation is gone with its buffer.
        self.end_session();
    }

    /// Start recording — sends `Cmd::Start` to the worker (instant).
    ///
    /// The returned receiver gets `()` once the first real sample of this dictation
    /// is captured; it disconnects if the worker stops or dies before that.
    pub fn start_recording(&self) -> Result<mpsc::Receiver<()>, String> {
        self.suppress.store(false, Ordering::SeqCst);
        let tx = self.cmd_tx.as_ref().ok_or("Audio worker not running")?;
        let (ready_tx, ready_rx) = mpsc::channel();
        tx.send(Cmd::Start(ready_tx))
            .map_err(|_| "Audio worker channel closed".to_string())?;

        crate::dev_log!("[AUDIO/CPAL] Start command sent to worker");
        Ok(ready_rx)
    }

    /// Drop (or stop dropping) what the worker records: covers the start beep.
    pub fn set_suppressed(&self, suppressed: bool) {
        self.suppress.store(suppressed, Ordering::SeqCst);
    }

    /// Send a Stop command to the worker. Returns a `StopHandle` to wait for results.
    ///
    /// This is a non-blocking send — call `StopHandle::wait()` AFTER dropping the Mutex
    /// to avoid holding it during the blocking recv (up to 5s).
    pub fn stop_recording(&self) -> Result<StopHandle, String> {
        // Released first: the dictation is over whatever happens below, and a
        // claim kept after a failed send would refuse every later start.
        self.end_session();
        let tx = self.cmd_tx.as_ref().ok_or("Audio worker not running")?;
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(Cmd::Stop(reply_tx))
            .map_err(|_| "Audio worker channel closed".to_string())?;

        self.suppress.store(false, Ordering::SeqCst);
        Ok(StopHandle { reply_rx })
    }
}

/// Handle returned by `stop_recording()`. Call `wait()` to get the audio buffer.
/// This lets you drop the `AudioCapture` Mutex before blocking on the reply.
pub struct StopHandle {
    reply_rx: mpsc::Receiver<Vec<f32>>,
}

impl StopHandle {
    /// Wait for the worker to return the audio buffer. Blocking (up to
    /// `STOP_REPLY_TIMEOUT`): call it from `spawn_blocking`.
    pub fn wait(self) -> Result<Vec<f32>, String> {
        let audio_data = self
            .reply_rx
            .recv_timeout(STOP_REPLY_TIMEOUT)
            .map_err(|_| "Timeout waiting for audio data from worker".to_string())?;

        crate::dev_log!(
            "[AUDIO/CPAL] Recording stopped: {} samples ({:.2}s at 16000Hz)",
            audio_data.len(),
            audio_data.len() as f32 / 16000.0
        );

        Ok(audio_data)
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.close_stream();
    }
}

// ── Worker thread ────────────────────────────────────────────────────────────

/// Pull everything the callback has written through the resampler into `converted`
/// (cleared first). Returns the device-rate sample count taken from the ring.
///
/// The ring's two halves go straight into the resampler: it is streaming, so
/// `push(a); push(b)` is `push(a ++ b)` without copying 4 s of audio first.
fn drain_ring(
    consumer: &mut Consumer<f32>,
    resampler: &mut AudioResampler,
    converted: &mut Vec<f32>,
) -> usize {
    converted.clear();
    let available = consumer.slots();
    let Ok(chunk) = consumer.read_chunk(available) else {
        return 0;
    };
    let (first, second) = chunk.as_slices();
    resampler.push(first, converted);
    resampler.push(second, converted);
    chunk.commit_all();
    available
}

fn run_worker(
    vad: Arc<Mutex<Option<SmoothedVad>>>,
    mut consumer: Consumer<f32>,
    overrun: Arc<AtomicU64>,
    cmd_rx: mpsc::Receiver<Cmd>,
    actual_rate: u32,
    target_rate: u32,
    options: &WorkerOptions,
) {
    let mut ready_tx: Option<mpsc::Sender<()>> = None;
    // Set when a dictation ends; the idle auto-close counts from here.
    let mut idle_since: Option<Instant> = None;
    let mut audio_buffer: Vec<f32> = Vec::new();
    let mut frame_accumulator: Vec<f32> = Vec::new();
    let mut recording = false;
    // Whether the device has delivered anything since this dictation started. The
    // pre-roll is prepended at `Cmd::Start`, so "buffer is empty" stopped meaning
    // "nothing was captured" long ago: on a cold stream a Stop would then return
    // the pre-roll alone — audio from *before* the press — and call it a dictation.
    let mut captured_this_session = false;
    let mut first_callback_logged = false;
    let mut last_audio = Instant::now();
    let mut ever_received = false;

    // Everything below this point works in target-rate samples. The device may deliver
    // any rate, so conversion happens here, once, on the way in — and the resampler is
    // stateful, which is what keeps the output continuous across callback boundaries.
    let mut resampler = AudioResampler::new(actual_rate, target_rate);
    // Reused across chunks; the resampler holds its own output buffer, so together they
    // keep the steady-state path free of per-chunk allocation.
    let mut converted: Vec<f32> = Vec::new();

    // Ring buffer holding the last PRE_ROLL_MS of audio captured while NOT recording.
    // Prepended to audio_buffer on Cmd::Start to recover the phrase onset.
    let pre_roll_capacity: usize = (target_rate as usize) * PRE_ROLL_MS / 1000;
    let mut pre_roll: VecDeque<f32> = VecDeque::with_capacity(pre_roll_capacity);

    loop {
        // Take whatever the callback has written since the last pass.
        let taken = drain_ring(&mut consumer, &mut resampler, &mut converted);
        // The callback only counts; a stalled worker sees the whole burst here, once.
        let lost = overrun.swap(0, Ordering::Relaxed);
        if lost > 0 {
            crate::dev_log!(
                "[AUDIO/WORKER] Ring overran: {} samples dropped while the worker was behind",
                lost
            );
        }
        if taken > 0 {
            last_audio = Instant::now();
            ever_received = true;
            let samples = &converted[..];
            if recording {
                // Usable output, not merely "the ring had bytes": the resampler
                // needs a full FFT block before it emits anything, and a Stop in
                // that window must still wait for the device (see `Cmd::Stop`).
                captured_this_session |= !samples.is_empty();
                if captured_this_session {
                    if let Some(tx) = ready_tx.take() {
                        let _ = tx.send(());
                    }
                }
                if !first_callback_logged {
                    crate::dev_log!(
                        "[AUDIO/WORKER] First audio chunk while recording: {} samples ({} captured)",
                        samples.len(),
                        taken
                    );
                    first_callback_logged = true;
                }
                note_peak(&options.peak, samples);
                if !samples.is_empty() {
                    let level = display_level(rms(samples));
                    options.level.store(level.to_bits(), Ordering::Relaxed);
                }
                if !options.suppress.load(Ordering::SeqCst) {
                    process_audio(samples, &vad, &mut frame_accumulator, &mut audio_buffer);
                }
            } else if pre_roll_capacity > 0 {
                // Not recording: keep the last PRE_ROLL_MS of audio as pre-roll.
                for &s in samples.iter() {
                    if pre_roll.len() == pre_roll_capacity {
                        pre_roll.pop_front();
                    }
                    pre_roll.push_back(s);
                }
            }
        }

        // Commands. The wait doubles as the ring poll interval: a quiet device still
        // lets Shutdown through, and a command never waits for audio to arrive.
        let first = match cmd_rx.recv_timeout(RING_POLL_INTERVAL) {
            Ok(cmd) => Some(cmd),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return, // capture dropped
        };
        for cmd in first.into_iter().chain(cmd_rx.try_iter()) {
            match cmd {
                Cmd::Start(ready) => {
                    ready_tx = Some(ready);
                    idle_since = None;
                    audio_buffer.clear();
                    frame_accumulator.clear();
                    recording = true;
                    captured_this_session = false;
                    options.peak.store(NO_PEAK, Ordering::Relaxed);
                    first_callback_logged = false;

                    // Deliberately NOT resetting the resampler here, unlike Handy, whose
                    // resampler is per-session. Ours runs continuously: the stream stays
                    // open between dictations to keep push-to-talk instant, so at this
                    // moment the resampler's state *is* the tail of the pre-roll we are
                    // about to prepend. Resetting would punch a ~21 ms hole exactly at the
                    // seam between the pre-roll and the new audio. The state is cleared on
                    // Stop instead, which is where a real session boundary exists.

                    // Reset VAD state for new session
                    if let Ok(mut guard) = vad.lock() {
                        if let Some(ref mut v) = *guard {
                            v.reset();
                        }
                    }

                    // Prepend pre-roll: raw samples captured just before PTT press.
                    // Bypasses VAD — this audio is already known to precede speech onset
                    // and running it through VAD would risk discarding it as silence.
                    let pre_roll_len = pre_roll.len();
                    if pre_roll_len > 0 {
                        // Part of the dictation: speech in it means the mic is live.
                        let (head, tail) = pre_roll.as_slices();
                        note_peak(&options.peak, head);
                        note_peak(&options.peak, tail);
                        audio_buffer.reserve(pre_roll_len);
                        audio_buffer.extend(pre_roll.drain(..));
                        crate::dev_log!(
                            "[AUDIO/WORKER] Recording started (pre-roll {} samples / {}ms prepended)",
                            pre_roll_len,
                            pre_roll_len * 1000 / target_rate as usize
                        );
                    } else {
                        crate::dev_log!("[AUDIO/WORKER] Recording started (no pre-roll available)");
                    }
                }
                Cmd::Stop(reply_tx) => {
                    // Note: recording=false is set before the wait intentionally.
                    // New Cmd::Start during the wait is deferred to the next loop iteration.
                    let was_recording = std::mem::replace(&mut recording, false);
                    options.level.store(0, Ordering::Relaxed);

                    // First-PTT race fix: if buffer is empty, wait for audio to arrive.
                    // On first PTT, ALSA can take 2s+ to open. Both Start and Stop
                    // queue before the stream produces any samples, resulting in 0 audio.
                    // Wait up to `stop_grace` for the first chunk — instant on warm PTTs.
                    // An unpaired Stop (a second one, or one for a session another
                    // path already ended) must not spend the grace window pulling
                    // idle-time audio into a buffer and returning it as a dictation.
                    if was_recording && !captured_this_session {
                        let grace = stop_grace(ever_received);
                        crate::dev_log!(
                            "[AUDIO/WORKER] Nothing captured yet on Stop — waiting up to {:?} for audio...",
                            grace
                        );
                        let deadline = Instant::now() + grace;
                        let mut data_received = false;
                        while Instant::now() < deadline {
                            if drain_ring(&mut consumer, &mut resampler, &mut converted) == 0 {
                                std::thread::sleep(RING_POLL_INTERVAL);
                                continue;
                            }
                            process_audio(
                                &converted,
                                &vad,
                                &mut frame_accumulator,
                                &mut audio_buffer,
                            );
                            // Audio arriving no longer implies usable output: the resampler
                            // needs a full FFT block before it emits anything, and the
                            // first pass after a reset always emits zero. Breaking on
                            // "audio arrived" would end this wait having captured nothing.
                            note_peak(&options.peak, &converted);
                            if !converted.is_empty() {
                                ever_received = true;
                                last_audio = Instant::now();
                                data_received = true;
                                captured_this_session = true;
                                break;
                            }
                        }
                        if data_received {
                            crate::dev_log!(
                                "[AUDIO/WORKER] Audio arrived, buffer: {} samples",
                                audio_buffer.len()
                            );
                        }
                    }

                    // Drain whatever the callback wrote since the last pass
                    drain_ring(&mut consumer, &mut resampler, &mut converted);
                    process_audio(&converted, &vad, &mut frame_accumulator, &mut audio_buffer);

                    // Drain the resampler itself: tens of milliseconds of real audio are
                    // still inside it, and that is the end of the last word. Goes through
                    // process_audio like everything else so the sample order relative to
                    // the VAD accumulator stays right.
                    converted.clear();
                    resampler.finish(&mut converted);
                    if !converted.is_empty() {
                        process_audio(&converted, &vad, &mut frame_accumulator, &mut audio_buffer);
                    }
                    // The flush fed silence through to displace that audio; drop that
                    // state so it does not colour the pre-roll captured from here on.
                    // Costs a short window where the pre-roll ring stays empty while the
                    // resampler refills — tens of milliseconds, against a 500 ms ring.
                    resampler.reset();

                    // Flush VAD accumulator — process any remaining partial frame
                    flush_vad_accumulator(&vad, &mut frame_accumulator, &mut audio_buffer);

                    // Not ready by now: the start waiting on it learns so at once.
                    ready_tx = None;
                    let samples = std::mem::take(&mut audio_buffer);
                    crate::dev_log!(
                        "[AUDIO/WORKER] Stop: returning {} samples ({:.2}s)",
                        samples.len(),
                        samples.len() as f32 / 16000.0
                    );
                    let _ = reply_tx.send(samples);
                    // Counted from the reply, not the Stop: the grace above can be long.
                    if was_recording {
                        idle_since = Some(Instant::now());
                    }
                }
                Cmd::Shutdown => {
                    crate::dev_log!("[AUDIO/WORKER] Shutdown command received");
                    return;
                }
            }
        }

        // Decided after the command drain, so a `Cmd::Start` queued during the last
        // wait is honoured rather than dropped with the channel. While recording, stay
        // up so `Cmd::Stop` can return what was captured; the exit follows right after.
        let timeout = if ever_received {
            STALLED_STREAM_TIMEOUT
        } else {
            STARTUP_STREAM_TIMEOUT
        };
        if !recording
            && options
                .idle_close
                .is_some_and(|d| idle_since.is_some_and(|t| t.elapsed() >= d))
        {
            crate::dev_log!("[AUDIO/WORKER] Idle after dictation — releasing device");
            return;
        }
        if !recording && last_audio.elapsed() >= timeout {
            crate::dev_log!(
                "[AUDIO/WORKER] No audio for {:?} while idle — releasing device",
                timeout
            );
            return;
        }
    }
}

/// Process audio samples through VAD (if enabled) into the buffer.
fn process_audio(
    samples: &[f32],
    vad: &Arc<Mutex<Option<SmoothedVad>>>,
    frame_acc: &mut Vec<f32>,
    audio_buffer: &mut Vec<f32>,
) {
    let Ok(mut vad_guard) = vad.lock() else {
        // If VAD lock fails, pass through raw audio
        audio_buffer.extend_from_slice(samples);
        return;
    };

    if let Some(ref mut vad_engine) = *vad_guard {
        // VAD enabled: accumulate into frames of SILERO_FRAME_SAMPLES
        frame_acc.extend_from_slice(samples);

        // Process complete frames in place over a cursor, then drain once. Avoids
        // a fresh Vec allocation + memmove per 480-sample frame (~33/s).
        let mut consumed = 0;
        while frame_acc.len() - consumed >= SILERO_FRAME_SAMPLES {
            let frame = &frame_acc[consumed..consumed + SILERO_FRAME_SAMPLES];
            match vad_engine.push_frame(frame) {
                Ok(VadFrame::Speech(speech_data)) => {
                    audio_buffer.extend_from_slice(speech_data);
                }
                Ok(VadFrame::Noise) => {} // discard silence
                Err(e) => {
                    // On VAD error, pass through raw audio
                    crate::dev_log!("[AUDIO] VAD error: {}, falling back to passthrough", e);
                    audio_buffer.extend_from_slice(frame);
                }
            }
            consumed += SILERO_FRAME_SAMPLES;
        }
        if consumed > 0 {
            frame_acc.drain(..consumed);
        }
    } else {
        // No VAD: passthrough
        audio_buffer.extend_from_slice(samples);
    }
}

/// Flush remaining samples in the VAD accumulator as raw audio.
fn flush_vad_accumulator(
    vad: &Arc<Mutex<Option<SmoothedVad>>>,
    frame_acc: &mut Vec<f32>,
    audio_buffer: &mut Vec<f32>,
) {
    if frame_acc.is_empty() {
        return;
    }

    let Ok(mut vad_guard) = vad.lock() else {
        audio_buffer.append(frame_acc);
        return;
    };

    if let Some(ref mut vad_engine) = *vad_guard {
        // Pad remaining samples to a full frame and process
        if !frame_acc.is_empty() {
            let mut final_frame = std::mem::take(frame_acc);
            final_frame.resize(SILERO_FRAME_SAMPLES, 0.0);
            match vad_engine.push_frame(&final_frame) {
                Ok(VadFrame::Speech(speech_data)) => {
                    audio_buffer.extend_from_slice(speech_data);
                }
                Ok(VadFrame::Noise) => {}
                Err(_) => {
                    audio_buffer.extend_from_slice(&final_frame);
                }
            }
        }
    } else {
        audio_buffer.append(frame_acc);
    }
}

// ── Device resolution (extracted for worker thread) ──────────────────────────

/// The device the worker opened, and the preferred one it stands in for when the
/// preferred one could not be opened.
struct ResolvedDevice {
    device: cpal::Device,
    fallback_from: Option<String>,
}

/// What the user asked for, or `None` when they asked for the system default.
fn preferred_name(device_name: Option<&str>) -> Option<&str> {
    match device_name {
        None | Some("pipewire" | "default" | "") => None,
        Some(name) => Some(name),
    }
}

/// The preferred device when it is there, else the system default, else the first
/// input the host lists. Each source is only queried when the previous one came
/// up empty: enumeration costs 1-2 s on ALSA. The flag tells a fallback apart.
fn first_available<D>(
    preferred: Option<D>,
    system_default: impl FnOnce() -> Option<D>,
    any_input: impl FnOnce() -> Option<D>,
) -> Option<(D, bool)> {
    if let Some(device) = preferred {
        return Some((device, false));
    }
    system_default()
        .or_else(any_input)
        .map(|device| (device, true))
}

/// The preference a stand-in replaces. Asking for the system default and getting
/// another input is no fallback from the user's choice: nothing to report or retry.
fn fallback_from(wanted: Option<&str>, fell_back: bool) -> Option<String> {
    wanted.filter(|_| fell_back).map(str::to_owned)
}

/// Never leaves the user without a microphone while one exists: a preferred device
/// that is unplugged (a USB webcam, a headset out of range) gives way to the system
/// default, then to any input. The preference itself is left alone so the device is
/// picked up again once it comes back (see `preferred_device_present`).
fn resolve_device(device_name: Option<&str>) -> Result<ResolvedDevice, String> {
    let host = cpal::default_host();
    let wanted = preferred_name(device_name);

    let preferred = match wanted {
        Some(name) => open_preferred(&host, name)?,
        None => None,
    };

    let (device, fell_back) = first_available(
        preferred,
        || host.default_input_device(),
        || host.input_devices().ok().and_then(|mut d| d.next()),
    )
    .ok_or_else(|| "No microphone detected".to_string())?;

    let fallback_from = fallback_from(wanted, fell_back);
    if let Some(name) = &fallback_from {
        crate::dev_log!(
            "[AUDIO/WORKER] Preferred device '{}' unavailable, falling back to {}",
            name,
            device.name().unwrap_or_else(|_| "unknown".to_string())
        );
    }
    Ok(ResolvedDevice {
        device,
        fallback_from,
    })
}

/// Open the device the user picked, `Ok(None)` when it is not there right now.
#[cfg(target_os = "linux")]
fn open_preferred(host: &cpal::Host, name: &str) -> Result<Option<cpal::Device>, String> {
    if name.starts_with("plughw:") {
        crate::dev_log!("[AUDIO/WORKER] Opening ALSA device: {}", name);
        return Ok(find_input_by_name(host, name));
    }

    crate::dev_log!(
        "[AUDIO/WORKER] PipeWire source: {}, setting as default...",
        name
    );
    if !is_valid_device_name(name) {
        return Err(format!("Invalid device name: '{}'", name));
    }

    // Bluetooth: switch card to headset profile (HFP) for mic access
    if let Some(card_name) = bluez_card_name(name) {
        crate::dev_log!(
            "[AUDIO/BT] Switching {} to headset-head-unit for mic access",
            card_name
        );
        match std::process::Command::new("pactl")
            .args(["set-card-profile", &card_name, "headset-head-unit"])
            .output()
        {
            Ok(o) if !o.status.success() => crate::dev_log!(
                "[AUDIO/BT] pactl set-card-profile failed: {}",
                String::from_utf8_lossy(&o.stderr)
            ),
            Err(e) => crate::dev_log!("[AUDIO/BT] Failed to run pactl: {}", e),
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    // PipeWire refuses an unknown source: that refusal is how a missing one shows.
    match std::process::Command::new("pactl")
        .args(["set-default-source", name])
        .output()
    {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            crate::dev_log!(
                "[AUDIO/WORKER] pactl set-default-source failed: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            return Ok(None);
        }
        Err(e) => {
            crate::dev_log!("[AUDIO/WORKER] Failed to run pactl: {}", e);
            return Ok(None);
        }
    }
    std::thread::sleep(Duration::from_millis(100));
    crate::dev_log!("[AUDIO/WORKER] Opening CPAL default (routed to PipeWire source)");
    Ok(host.default_input_device())
}

/// Open the device the user picked, `Ok(None)` when it is not there right now.
/// Elsewhere the names offered in settings are cpal's own, so they are matched as is.
#[cfg(not(target_os = "linux"))]
fn open_preferred(host: &cpal::Host, name: &str) -> Result<Option<cpal::Device>, String> {
    crate::dev_log!("[AUDIO/WORKER] Opening input device: {}", name);
    Ok(find_input_by_name(host, name))
}

fn find_input_by_name(host: &cpal::Host, name: &str) -> Option<cpal::Device> {
    host.input_devices()
        .ok()?
        .find(|d| d.name().is_ok_and(|n| n == name))
}

#[cfg(target_os = "linux")]
fn bluez_card_name(source: &str) -> Option<String> {
    let mac = source
        .strip_prefix("bluez_input.")?
        .rsplitn(2, '.')
        .last()?;
    Some(format!("bluez_card.{}", mac))
}

#[cfg(target_os = "linux")]
/// ALSA card id inside `plughw:CARD=<id>,DEV=<n>`.
fn alsa_card_id(device: &str) -> Option<&str> {
    device
        .strip_prefix("plughw:CARD=")?
        .split(',')
        .next()
        .filter(|id| !id.is_empty())
}

#[cfg(target_os = "linux")]
/// Card ids listed in `/proc/asound/cards` (` 1 [Generic        ]: HDA-Intel - ...`).
fn alsa_card_ids(cards: &str) -> impl Iterator<Item = &str> {
    cards.lines().filter_map(|line| {
        let (_, rest) = line.split_once('[')?;
        let (id, _) = rest.split_once(']')?;
        Some(id.trim())
    })
}

/// Whether the preferred device is back, checked before each dictation while the
/// worker runs on a fallback. Cheap where it can be: a file read for ALSA cards.
#[must_use]
pub fn preferred_device_present(device_name: Option<&str>) -> bool {
    let Some(name) = preferred_name(device_name) else {
        return false;
    };
    preferred_present_on_host(name)
}

#[cfg(target_os = "linux")]
fn preferred_present_on_host(name: &str) -> bool {
    if let Some(card) = alsa_card_id(name) {
        return std::fs::read_to_string("/proc/asound/cards")
            .is_ok_and(|cards| alsa_card_ids(&cards).any(|id| id == card));
    }
    // A Bluetooth headset only exposes its source once in HFP: the card is what tells
    // it is connected, and opening it switches the profile.
    let (listing, wanted) = match bluez_card_name(name) {
        Some(card) => ("cards", card),
        None => ("sources", name.to_string()),
    };
    std::process::Command::new("pactl")
        .args(["list", "short", listing])
        .env("LC_ALL", "C")
        .output()
        .is_ok_and(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .any(|l| l.split('\t').nth(1) == Some(wanted.as_str()))
        })
}

#[cfg(not(target_os = "linux"))]
fn preferred_present_on_host(name: &str) -> bool {
    find_input_by_name(&cpal::default_host(), name).is_some()
}

// ── Config negotiation (extracted for worker thread) ─────────────────────────

fn negotiate_config(
    device: &cpal::Device,
    target_sample_rate: u32,
) -> Result<(cpal::StreamConfig, u32), String> {
    let desired = cpal::StreamConfig {
        channels: 1,
        sample_rate: cpal::SampleRate(target_sample_rate),
        buffer_size: cpal::BufferSize::Default,
    };

    if let Ok(supported_ranges) = device.supported_input_configs() {
        for range in supported_ranges {
            if range.channels() == 1
                && range.min_sample_rate().0 <= target_sample_rate
                && range.max_sample_rate().0 >= target_sample_rate
            {
                return Ok((desired, target_sample_rate));
            }
        }
    }

    let default_config = device
        .default_input_config()
        .map_err(|e| format!("No supported input config: {}", e))?;

    let native_rate = default_config.sample_rate().0;
    let config = cpal::StreamConfig {
        channels: 1,
        sample_rate: cpal::SampleRate(native_rate),
        buffer_size: cpal::BufferSize::Default,
    };

    crate::dev_log!(
        "[AUDIO/WORKER] Device doesn't support {}Hz, using {}Hz with resampling",
        target_sample_rate,
        native_rate
    );

    Ok((config, native_rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bare `run_worker` on its own thread, fed by hand through the same ring the
    /// cpal callback would write to.
    struct WorkerUnderTest {
        producer: rtrb::Producer<f32>,
        cmd_tx: mpsc::Sender<Cmd>,
        handle: std::thread::JoinHandle<()>,
        level: Arc<AtomicU32>,
        peak: Arc<AtomicU32>,
    }

    impl WorkerUnderTest {
        fn spawn() -> Self {
            Self::spawn_with(Arc::new(AtomicBool::new(false)), None)
        }

        fn spawn_with(suppress: Arc<AtomicBool>, idle_close: Option<Duration>) -> Self {
            let (producer, consumer) = RingBuffer::<f32>::new(ring_capacity(16_000));
            let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
            let vad = Arc::new(Mutex::new(None));
            let overrun = Arc::new(AtomicU64::new(0));
            let options = WorkerOptions {
                suppress,
                idle_close,
                level: Arc::new(AtomicU32::new(0)),
                peak: Arc::new(AtomicU32::new(NO_PEAK)),
            };
            let level = Arc::clone(&options.level);
            let peak = Arc::clone(&options.peak);
            let handle = std::thread::spawn(move || {
                run_worker(vad, consumer, overrun, cmd_rx, 16_000, 16_000, &options);
            });
            Self {
                producer,
                cmd_tx,
                handle,
                level,
                peak,
            }
        }

        fn start(&self) -> mpsc::Receiver<()> {
            let (ready_tx, ready_rx) = mpsc::channel();
            self.cmd_tx.send(Cmd::Start(ready_tx)).expect("send Start");
            ready_rx
        }

        fn feed_silence(&mut self) {
            self.feed(&[0.0; 160]);
        }

        fn feed(&mut self, samples: &[f32]) {
            let (_, rest) = self.producer.push_partial_slice(samples);
            assert!(
                rest.is_empty(),
                "test ring must take the whole feed — worker not draining?"
            );
        }

        /// Block until the worker has taken everything fed so far and finished that
        /// pass (it commits the ring before processing), so a test can flip shared
        /// flags knowing which samples saw which value.
        fn wait_drained(&self) {
            let deadline = Instant::now() + SLACK;
            while self.producer.slots() < self.producer.buffer().capacity() {
                assert!(Instant::now() < deadline, "worker did not drain the ring");
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(RING_POLL_INTERVAL * 2);
        }

        fn exits_within(&self, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                if self.handle.is_finished() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        }

        fn stop(&self) -> Vec<f32> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.cmd_tx.send(Cmd::Stop(reply_tx)).expect("send Stop");
            reply_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("Stop must still answer")
        }
    }

    const SLACK: Duration = Duration::from_secs(2);

    /// A stand-in for a worker thread that is alive until the test lets it go.
    fn live_worker() -> (std::thread::JoinHandle<()>, mpsc::Sender<()>) {
        let (tx, rx) = mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let _ = rx.recv();
        });
        (handle, tx)
    }

    #[test]
    fn reopen_is_decided_on_the_worker_and_the_device_it_holds() {
        // Nothing running: open.
        assert!(needs_reopen(false, false, None, None, false));
        // Live worker on the wanted device, nothing reported: leave it alone. This
        // is the case the claim protects — reopening here kills the dictation.
        assert!(!needs_reopen(
            true,
            false,
            Some("mic-a"),
            Some("mic-a"),
            false
        ));
        // Enumerating (worker alive, nothing reported) on the wanted device: the
        // Start is already queued on it, do not respawn.
        assert!(!needs_reopen(
            true,
            false,
            Some("mic-a"),
            Some("mic-a"),
            false
        ));
        // A reported failure does justify a respawn.
        assert!(needs_reopen(
            true,
            true,
            Some("mic-a"),
            Some("mic-a"),
            false
        ));
        // A device change the settings window deferred is picked up here.
        assert!(needs_reopen(
            true,
            false,
            Some("mic-a"),
            Some("mic-b"),
            false
        ));
        assert!(needs_reopen(true, false, None, Some("mic-b"), false));
        // A worker that died must be replaced whatever the device says.
        assert!(needs_reopen(
            false,
            false,
            Some("mic-a"),
            Some("mic-a"),
            false
        ));
        // Running on a stand-in while the preferred device came back: reopen on it.
        assert!(needs_reopen(
            true,
            false,
            Some("mic-a"),
            Some("mic-a"),
            true
        ));
    }

    #[test]
    fn the_preferred_device_wins_and_no_other_source_is_queried() {
        let picked = first_available(
            Some("webcam"),
            || panic!("default queried although the preferred device opened"),
            || panic!("inputs enumerated although the preferred device opened"),
        );
        assert_eq!(picked, Some(("webcam", false)));
    }

    #[test]
    fn a_missing_device_falls_back_to_the_default_then_to_any_input() {
        assert_eq!(
            first_available(None, || Some("default"), || panic!("enumerated")),
            Some(("default", true))
        );
        assert_eq!(
            first_available(None, || None, || Some("first")),
            Some(("first", true))
        );
        assert_eq!(first_available::<&str>(None, || None, || None), None);
    }

    #[test]
    fn default_aliases_are_not_a_preference() {
        for alias in [None, Some(""), Some("default"), Some("pipewire")] {
            assert_eq!(preferred_name(alias), None);
            assert!(!preferred_device_present(alias));
        }
        assert_eq!(preferred_name(Some("mic")), Some("mic"));
    }

    #[test]
    fn only_a_missed_preference_is_a_fallback() {
        assert_eq!(
            fallback_from(Some("webcam"), true),
            Some("webcam".to_string())
        );
        assert_eq!(fallback_from(Some("webcam"), false), None);
        assert_eq!(fallback_from(None, true), None);
        assert_eq!(fallback_from(None, false), None);
    }

    #[test]
    fn a_fallback_is_announced_once_and_its_end_too() {
        let using = || "Built-in mic".to_string();
        assert_eq!(
            device_notice(None, Some("webcam"), using),
            Some(DeviceNotice::Fallback {
                wanted: "webcam".into(),
                using: "Built-in mic".into()
            })
        );
        // Respawn on the same stand-in: already said.
        assert_eq!(
            device_notice(Some("webcam"), Some("webcam"), || panic!("named again")),
            None
        );
        // Switched to another missing device: say which one now.
        assert_eq!(
            device_notice(Some("webcam"), Some("headset"), using),
            Some(DeviceNotice::Fallback {
                wanted: "headset".into(),
                using: "Built-in mic".into()
            })
        );
        // Back on the preferred device.
        assert_eq!(
            device_notice(Some("webcam"), None, using),
            Some(DeviceNotice::Restored)
        );
        // Nothing changed.
        assert_eq!(device_notice(None, None, using), None);
    }

    #[test]
    fn the_notice_serializes_as_the_overlay_expects() {
        let json = serde_json::to_value(DeviceNotice::Fallback {
            wanted: "w".into(),
            using: "u".into(),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "fallback", "wanted": "w", "using": "u"})
        );
        assert_eq!(
            serde_json::to_value(DeviceNotice::NoMicrophone).unwrap(),
            serde_json::json!({"kind": "no_microphone"})
        );
    }

    #[test]
    fn a_returned_preferred_device_reopens_once() {
        let capture = AudioCapture::new(16_000);
        *capture.fallback_for.lock().unwrap() = Some("webcam".into());
        // Missing when the worker fell back.
        capture.preferred_seen.store(false, Ordering::SeqCst);
        let reopen = |present| {
            needs_reopen(
                true,
                false,
                Some("webcam"),
                Some("webcam"),
                capture.preferred_returned(present),
            )
        };
        assert!(!reopen(false));
        assert!(reopen(true));
        assert!(!reopen(true));
    }

    #[test]
    fn a_listed_but_unopenable_device_is_retried_only_after_it_returns() {
        let capture = AudioCapture::new(16_000);
        *capture.fallback_for.lock().unwrap() = Some("webcam".into());
        // Listed when the worker fell back (busy, A2DP-only): no retry loop.
        capture.preferred_seen.store(true, Ordering::SeqCst);
        assert!(!capture.preferred_returned(true));
        assert!(!capture.preferred_returned(true));
        // Unplugged, then back: one retry.
        assert!(!capture.preferred_returned(false));
        assert!(capture.preferred_returned(true));
        assert!(!capture.preferred_returned(true));
        // Not on a fallback: never.
        *capture.fallback_for.lock().unwrap() = None;
        assert!(!capture.preferred_returned(false));
        assert!(!capture.preferred_returned(true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn alsa_card_presence_is_read_from_the_card_list() {
        let cards = " 1 [Generic        ]: HDA-Intel - HD-Audio Generic\n                      HD-Audio Generic at 0xfcb00000 irq 104\n 2 [U0x46d0x825     ]: USB-Audio - USB Device 0x46d:0x825\n";
        let id = alsa_card_id("plughw:CARD=U0x46d0x825,DEV=0");
        assert_eq!(id, Some("U0x46d0x825"));
        assert!(alsa_card_ids(cards).any(|c| Some(c) == id));
        assert!(!alsa_card_ids(" 1 [Generic        ]: HDA\n").any(|c| Some(c) == id));
        assert_eq!(alsa_card_id("bluez_input.AA"), None);
        assert_eq!(alsa_card_id("plughw:CARD=,DEV=0"), None);
    }

    #[test]
    fn a_second_session_is_refused_while_a_worker_holds_one() {
        let mut capture = AudioCapture::new(16_000);
        let (handle, release) = live_worker();
        capture.worker_handle = Some(handle);

        capture.try_begin_session().expect("first claim");
        assert!(
            capture.try_begin_session().is_err(),
            "a start under a live dictation must be refused, not reopen the stream \
             and take the worker (and its buffer) down with it"
        );

        capture.end_session();
        capture
            .try_begin_session()
            .expect("the next dictation must be allowed once the session ended");

        drop(release);
        capture.worker_handle.take().expect("handle").join().ok();
    }

    #[test]
    fn a_claim_survives_the_window_where_the_stream_is_not_open_yet() {
        let mut capture = AudioCapture::new(16_000);
        let (handle, release) = live_worker();
        capture.worker_handle = Some(handle);
        // The worker is enumerating the device: it exists and already holds the
        // queued Start, but has not reached `stream.play()` yet.
        assert!(
            !capture.is_open.load(Ordering::SeqCst),
            "precondition: the worker has not reached stream.play() yet"
        );
        assert!(!capture.stream_failed(), "precondition: nothing reported");

        capture.try_begin_session().expect("first claim");
        assert!(
            capture.try_begin_session().is_err(),
            "the claim must hold during device enumeration — that is the window \
             where a reopen would kill the worker that owns the dictation"
        );

        drop(release);
        capture.worker_handle.take().expect("handle").join().ok();
    }

    #[test]
    fn a_claim_left_behind_by_a_dead_caller_does_not_wedge_recording() {
        let mut capture = AudioCapture::new(16_000);
        capture.try_begin_session().expect("claim");
        // No worker can be holding it: the caller died before stopping.
        capture
            .try_begin_session()
            .expect("no worker means no session to protect");
    }

    #[test]
    fn stop_waits_for_the_device_even_when_a_pre_roll_filled_the_buffer() {
        let mut worker = WorkerUnderTest::spawn();
        // Pre-roll: captured before the press, so it lands in the buffer at Start.
        worker.feed(&[0.5; 480]);
        std::thread::sleep(Duration::from_millis(50));
        let _ready = worker.start();
        std::thread::sleep(Duration::from_millis(50));

        // The device delivers the dictation itself only after the Stop is queued —
        // a cold stream. The buffer is not empty (pre-roll), which is exactly the
        // case the old `audio_buffer.is_empty()` grace refused to wait for.
        let (reply_tx, reply_rx) = mpsc::channel();
        worker.cmd_tx.send(Cmd::Stop(reply_tx)).expect("send Stop");
        std::thread::sleep(Duration::from_millis(150));
        worker.feed(&[0.25; 320]);

        let captured = reply_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Stop must answer");
        assert_eq!(
            captured.len(),
            800,
            "pre-roll (480) + the dictation that arrived during the grace window (320)"
        );
        assert!(
            captured[..480].iter().all(|s| *s == 0.5),
            "precondition: the pre-roll really was in the buffer at Stop, which is \
             what made the old `audio_buffer.is_empty()` grace refuse to wait"
        );
        assert!(
            captured[480..].iter().all(|s| *s == 0.25),
            "the dictation arrived during the grace window and must be in the result"
        );

        worker.cmd_tx.send(Cmd::Shutdown).expect("send Shutdown");
        worker.handle.join().expect("worker panicked");
    }

    #[test]
    fn a_reported_stream_error_is_visible_to_the_next_start() {
        let capture = AudioCapture::new(16_000);
        assert!(!capture.stream_failed(), "nothing has failed yet");
        capture.is_open.store(true, Ordering::SeqCst);
        assert!(
            !capture.stream_failed(),
            "an open stream with no error must not ask for a respawn"
        );
        capture.stream_error.store(true, Ordering::SeqCst);
        assert!(
            capture.stream_failed(),
            "a failed stream must be replaced, or the next PTT records silence"
        );
    }

    #[test]
    fn close_stream_clears_stream_error() {
        let mut capture = AudioCapture::new(16_000);
        capture.stream_error.store(true, Ordering::SeqCst);
        capture.close_stream(); // no worker: only the state reset runs
        assert!(!capture.stream_error.load(Ordering::SeqCst));
    }

    #[test]
    fn idle_worker_releases_a_stalled_stream() {
        let mut worker = WorkerUnderTest::spawn();
        worker.feed_silence();
        assert!(
            !worker.exits_within(STALLED_STREAM_TIMEOUT / 2),
            "a short gap must not drop the stream"
        );
        assert!(
            worker.exits_within(STALLED_STREAM_TIMEOUT / 2 + SLACK),
            "worker must exit once no audio arrived for {:?}",
            STALLED_STREAM_TIMEOUT
        );
        worker.handle.join().expect("worker panicked");
    }

    #[test]
    fn recording_worker_stays_up_while_stalled() {
        let mut worker = WorkerUnderTest::spawn();
        worker.feed_silence();
        let _ready = worker.start();
        assert!(
            !worker.exits_within(STALLED_STREAM_TIMEOUT + Duration::from_millis(600)),
            "a recording worker must wait for Cmd::Stop, not drop the captured audio"
        );
        let samples = worker.stop();
        assert_eq!(
            samples.len(),
            160,
            "Stop returns what was fed before the stall"
        );
        assert!(
            worker.exits_within(SLACK),
            "once idle again the worker must release the dead stream"
        );
        worker.handle.join().expect("worker panicked");
    }

    #[test]
    fn rms_of_a_constant_and_of_silence() {
        assert_eq!(rms(&[]), 0.0);
        assert_eq!(rms(&[0.0; 160]), 0.0);
        assert!((rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn display_level_is_a_clamped_db_scale() {
        assert_eq!(display_level(0.0), 0.0);
        assert_eq!(display_level(f32::NAN), 0.0);
        assert_eq!(display_level(1e-6), 0.0, "below the -60 dB floor");
        assert!((display_level(1.0) - 1.0).abs() < 1e-6);
        assert!(
            (display_level(0.001) - 0.0).abs() < 1e-4,
            "-60 dB is the floor"
        );
        assert!(
            (display_level(0.031_622_8) - 0.5).abs() < 1e-3,
            "-30 dB is half way"
        );
        assert_eq!(display_level(4.0), 1.0, "clipped input stays at full scale");
    }

    #[test]
    fn worker_publishes_the_level_while_recording_and_clears_it_on_stop() {
        let mut w = WorkerUnderTest::spawn();
        let level = Arc::clone(&w.level);
        let _ready = w.start();
        // Fed before the Start is processed, the audio would go to the pre-roll.
        std::thread::sleep(RING_POLL_INTERVAL * 5);
        w.feed(&[0.5; 1600]);
        let deadline = Instant::now() + Duration::from_secs(2);
        while f32::from_bits(level.load(Ordering::Relaxed)) == 0.0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let seen = f32::from_bits(level.load(Ordering::Relaxed));
        assert!(seen > 0.8, "a loud feed reads near full scale, got {seen}");
        let _ = w.stop();
        assert_eq!(f32::from_bits(level.load(Ordering::Relaxed)), 0.0);
        w.cmd_tx.send(Cmd::Shutdown).expect("send Shutdown");
        w.handle.join().expect("worker panicked");
    }

    #[test]
    fn digital_silence_needs_samples_and_no_sound() {
        assert!(
            !is_digital_silence(None),
            "nothing delivered is not a silent mic"
        );
        assert!(is_digital_silence(Some(0.0)));
        assert!(
            !is_digital_silence(Some(0.001)),
            "a quiet room is not digital silence"
        );
    }

    fn peak_after(feed: &[f32]) -> Option<f32> {
        let mut w = WorkerUnderTest::spawn();
        let peak = Arc::clone(&w.peak);
        let _ready = w.start();
        std::thread::sleep(RING_POLL_INTERVAL * 5);
        w.feed(feed);
        std::thread::sleep(RING_POLL_INTERVAL * 5);
        let _ = w.stop();
        w.cmd_tx.send(Cmd::Shutdown).expect("send Shutdown");
        w.handle.join().expect("worker panicked");
        let bits = peak.load(Ordering::Relaxed);
        (bits != NO_PEAK).then(|| f32::from_bits(bits))
    }

    #[test]
    fn worker_records_the_session_peak_before_the_vad() {
        let zeros = peak_after(&[0.0; 1600]);
        assert!(
            is_digital_silence(zeros),
            "a muted mic reads as silence: {zeros:?}"
        );
        let mut speech = vec![0.0; 1600];
        speech[800] = -0.25;
        let loud = peak_after(&speech).expect("samples arrived");
        assert!(
            (loud - 0.25).abs() < 1e-3,
            "peak is the loudest |sample|, got {loud}"
        );
    }

    #[test]
    fn drain_ring_feeds_both_halves_in_order() {
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(100);
        let mut resampler = AudioResampler::new(16_000, 16_000); // passthrough
        let mut converted = Vec::new();
        // Fill, drain, then write past the end so the next read wraps around.
        assert!(producer.push_partial_slice(&[0.0; 60]).1.is_empty());
        assert_eq!(
            drain_ring(&mut consumer, &mut resampler, &mut converted),
            60
        );
        let wrapped: Vec<f32> = (0..80).map(|i| i as f32).collect();
        assert!(producer.push_partial_slice(&wrapped).1.is_empty());
        assert_eq!(
            drain_ring(&mut consumer, &mut resampler, &mut converted),
            80
        );
        assert_eq!(
            converted, wrapped,
            "both ring halves, in order, nothing duplicated"
        );
        assert_eq!(
            drain_ring(&mut consumer, &mut resampler, &mut converted),
            0,
            "nothing left"
        );
        assert!(converted.is_empty(), "drain clears the output first");
    }

    #[test]
    fn shutdown_is_processed_without_audio() {
        let worker = WorkerUnderTest::spawn();
        worker.cmd_tx.send(Cmd::Shutdown).expect("send Shutdown");
        assert!(
            worker.exits_within(Duration::from_secs(1)),
            "Shutdown must not wait for a sample to arrive"
        );
        worker.handle.join().expect("worker panicked");
    }

    #[test]
    fn stop_returns_pre_roll_and_everything_written_before_it() {
        let mut worker = WorkerUnderTest::spawn();
        // Idle: more than the pre-roll ring holds, so only its tail can survive —
        // which is how this test tells the pre-roll path from a recording.
        let pre_roll_capacity = 16_000 * PRE_ROLL_MS / 1000;
        worker.feed(&vec![0.1; pre_roll_capacity + 2_000]);
        std::thread::sleep(RING_POLL_INTERVAL * 5);
        let _ready = worker.start();
        std::thread::sleep(RING_POLL_INTERVAL * 5);
        worker.feed(&[0.2; 1_600]); // recording: captured
        let samples = worker.stop(); // drains the ring before answering
        assert_eq!(
            samples.len(),
            pre_roll_capacity + 1_600,
            "pre-roll tail + recording, nothing lost"
        );
        assert!(samples[..pre_roll_capacity].iter().all(|&s| s == 0.1));
        assert!(samples[pre_roll_capacity..].iter().all(|&s| s == 0.2));
        worker.cmd_tx.send(Cmd::Shutdown).expect("send Shutdown");
        worker.handle.join().expect("worker panicked");
    }

    #[test]
    fn start_queued_during_the_last_wait_is_honoured() {
        let mut worker = WorkerUnderTest::spawn();
        worker.feed_silence();
        // Land the Start shortly before the release check; it must be drained and
        // honoured, not dropped with the channel.
        std::thread::sleep(STALLED_STREAM_TIMEOUT - Duration::from_millis(300));
        let _ready = worker.start();
        assert!(
            !worker.exits_within(Duration::from_millis(800)),
            "a Start queued during the release tick must start a recording, not be lost"
        );
        let _ = worker.stop();
        worker.handle.join().expect("worker panicked");
    }

    #[test]
    fn ready_fires_on_the_first_captured_sample_not_on_start() {
        let mut worker = WorkerUnderTest::spawn();
        let ready = worker.start();
        assert!(
            ready.recv_timeout(Duration::from_millis(200)).is_err(),
            "no sample yet: the mic is not live, nothing may say it is"
        );
        worker.feed(&[0.3; 160]);
        ready
            .recv_timeout(SLACK)
            .expect("the first captured sample must fire the ready signal");
        let _ = worker.stop();
        worker.cmd_tx.send(Cmd::Shutdown).expect("send Shutdown");
        worker.handle.join().expect("worker panicked");
    }

    #[test]
    fn ready_disconnects_when_stopped_before_the_mic_delivered() {
        let worker = WorkerUnderTest::spawn();
        let ready = worker.start();
        // Cold stream that never delivers: Stop waits its grace, then answers.
        let (reply_tx, reply_rx) = mpsc::channel();
        worker.cmd_tx.send(Cmd::Stop(reply_tx)).expect("send Stop");
        assert_eq!(
            ready.recv_timeout(STARTUP_STREAM_TIMEOUT + SLACK),
            Err(mpsc::RecvTimeoutError::Disconnected),
            "a start waiting on readiness must learn the session ended"
        );
        assert!(reply_rx
            .recv_timeout(SLACK)
            .expect("Stop answers")
            .is_empty());
        // The never-delivering worker may already have released the device.
        let _ = worker.cmd_tx.send(Cmd::Shutdown);
        worker.handle.join().expect("worker panicked");
    }

    /// The reported defect: a cold stream (ALSA/Bluetooth, 2 s+ to deliver) used to
    /// get 500 ms after Stop, and the whole dictation came back empty.
    #[test]
    fn stop_on_a_cold_stream_waits_past_the_old_500ms_grace() {
        let mut worker = WorkerUnderTest::spawn();
        let _ready = worker.start();
        let (reply_tx, reply_rx) = mpsc::channel();
        worker.cmd_tx.send(Cmd::Stop(reply_tx)).expect("send Stop");
        std::thread::sleep(Duration::from_millis(1_500));
        worker.feed(&[0.25; 320]);
        let captured = reply_rx.recv_timeout(SLACK).expect("Stop must answer");
        assert_eq!(captured.len(), 320, "the late first chunk is the dictation");
        worker.cmd_tx.send(Cmd::Shutdown).expect("send Shutdown");
        worker.handle.join().expect("worker panicked");
    }

    #[test]
    fn stop_grace_is_short_only_on_a_warm_stream() {
        assert_eq!(stop_grace(true), Duration::from_millis(500));
        assert_eq!(stop_grace(false), STARTUP_STREAM_TIMEOUT);
        assert!(STOP_REPLY_TIMEOUT > STARTUP_STREAM_TIMEOUT);
    }

    #[test]
    fn suppressed_audio_stays_out_of_the_dictation() {
        let suppress = Arc::new(AtomicBool::new(false));
        let mut worker = WorkerUnderTest::spawn_with(Arc::clone(&suppress), None);
        let ready = worker.start();
        std::thread::sleep(RING_POLL_INTERVAL * 5);
        worker.feed(&[0.1; 160]);
        ready.recv_timeout(SLACK).expect("ready");
        worker.wait_drained();
        suppress.store(true, Ordering::SeqCst);
        worker.feed(&[0.9; 320]); // the beep
        worker.wait_drained();
        suppress.store(false, Ordering::SeqCst);
        worker.feed(&[0.2; 160]); // the tail: Stop itself must collect it
        let samples = worker.stop();
        assert!(
            !samples.contains(&0.9),
            "the beep must not reach the transcription"
        );
        assert_eq!(samples.len(), 320, "speech around the beep is kept");
        worker.cmd_tx.send(Cmd::Shutdown).expect("send Shutdown");
        worker.handle.join().expect("worker panicked");
    }

    /// The auto-close is decided by the worker between commands, so a Start that
    /// arrives before the delay keeps the stream (no outside thread racing it).
    #[test]
    fn idle_close_releases_after_the_delay_and_a_new_start_cancels_it() {
        let idle = Duration::from_millis(400);
        let mut worker = WorkerUnderTest::spawn_with(Arc::new(AtomicBool::new(false)), Some(idle));
        let _r = worker.start();
        std::thread::sleep(RING_POLL_INTERVAL * 5);
        worker.feed_silence();
        let _ = worker.stop();
        std::thread::sleep(idle / 2);
        let _r = worker.start(); // cancels the pending close
        std::thread::sleep(RING_POLL_INTERVAL * 5);
        worker.feed_silence();
        assert!(
            !worker.exits_within(idle * 2),
            "a recording worker must not be auto-closed"
        );
        let _ = worker.stop();
        assert!(
            worker.exits_within(idle + SLACK),
            "idle after the dictation: the device is released"
        );
        worker.handle.join().expect("worker panicked");
    }
}
