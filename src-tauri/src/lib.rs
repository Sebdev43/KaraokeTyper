//! KaraokeTyper — offline push-to-talk dictation.
//!
//! # Platform support
//!
//! The three desktop targets are built and published, but they are not equal
//! and pretending otherwise would mislead whoever reads this next. Linux is
//! where the product is designed and tested daily; Windows and macOS get the
//! portable half of every feature, and the table says which half.
//!
//! | | Linux | Windows | macOS |
//! |---|---|---|---|
//! | Capture, transcription, models | yes | yes | yes |
//! | GPU acceleration | Vulkan | Vulkan | Metal |
//! | Keyboard push-to-talk | evdev (works with any window focused) | rdev | rdev |
//! | **Mouse-button** push-to-talk | yes (evdev reads `BTN_*`) | **no** | **no** |
//! | Typing into the focused app | xdotool / wtype / uinput | enigo | enigo |
//! | Terminal detection (GNOME extension) | yes | — | — |
//! | Published artefacts | .deb, .rpm, .AppImage | .msi, .exe | .dmg (Apple Silicon) |
//!
//! Mouse push-to-talk is the one asymmetry a user actually runs into: `rdev`
//! only reports keys here, so a `Mouse5` shortcut silently never fires off
//! Linux. Anything else platform-specific lives behind `cfg(target_os = ...)`
//! and falls back rather than failing — see `keyboard_listener`, `output`,
//! `audio_devices` and `gnome_extension`.

#[macro_use]
mod logging;

mod app_data;
mod audio;
mod audio_devices;
mod audio_feedback;
mod autostart;
mod catalog;
mod config;
mod glibc_compat;
mod gnome_extension;
mod gpu;
mod history;
mod i18n;
mod keyboard_listener;
mod memory;
mod model_downloader;
mod ollama_client;
mod output;
mod resampler;
mod session_feedback;
mod shortcut_activation;
mod shortcut_session;
mod stt;
mod text_processing;
mod tray_language;
mod updater;
mod vad;

// Linux-specific modules
#[cfg(debug_assertions)]
mod e2e_trigger;
#[cfg(target_os = "linux")]
mod evdev_listener;

// CPAL audio capture (cross-platform: ALSA on Linux, CoreAudio on macOS, WASAPI on Windows)
// Key design: stream opened once on first PTT, kept paused between recordings for instant response

use audio::AudioCapture;
use config::{AppConfig, ShortcutActivation};
use output::TextOutput;
use serde::Serialize;
use specta::Type;
use std::sync::{Arc, Mutex};

// ============================================================================
// Types for tauri-specta typed commands
// ============================================================================

/// System information
#[derive(Clone, Serialize, Type)]
pub struct SystemInfo {
    pub os: String,
    pub arch: String,
    pub display_server: String,
    pub desktop_environment: String,
}

/// GPU acceleration status
#[derive(Clone, Serialize, Type)]
pub struct GpuInfo {
    pub available: bool,
    pub backend: String,
    pub device_name: Option<String>,
    /// Number of consecutive GPU initialization failures
    pub failure_count: u32,
    /// Whether GPU is auto-disabled due to too many failures
    pub disabled_by_failures: bool,
    /// Detected VRAM in MB (None if detection failed)
    pub vram_mb: Option<u32>,
    /// Recommended model name based on VRAM
    pub recommended_model: Option<String>,
}

/// What the settings footer shows: the engine that will run the next dictation,
/// where it runs, and how long the last one took.
#[derive(Clone, Serialize, Type)]
pub struct RuntimeStatus {
    /// Short engine name ("Whisper", "Parakeet").
    pub engine: String,
    /// Model the engine runs (the configured Whisper model, or the engine's own).
    pub model: String,
    /// Whether that engine runs on the GPU.
    pub gpu: bool,
    /// Release → text typed of the last dictation, if one completed this session.
    pub last_latency_ms: Option<u32>,
}

/// GPU status for real-time monitoring and events
#[derive(Clone, Serialize, Type)]
pub struct GpuStatus {
    /// Current mode: "gpu" or "cpu"
    pub mode: String,
    /// GPU device name if using GPU
    pub device_name: Option<String>,
    /// Reason for CPU fallback if applicable
    pub fallback_reason: Option<String>,
    /// Current failure count
    pub failure_count: u32,
}

/// Why the ONNX engines (Parakeet, Canary) run on the CPU rather than CUDA.
#[derive(Clone, Copy, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum OnnxFallbackReason {
    /// This platform's ONNX Runtime has no CUDA provider.
    NoCudaBuild,
    /// GPU acceleration is off in the settings.
    GpuOff,
    /// No NVIDIA GPU or driver found.
    NoNvidia,
    /// CUDA 12 / cuDNN 9 are not on this machine; the app downloads them
    /// (`missing_libs`, `runtime_download_mb`).
    RuntimeMissing,
    /// The CUDA provider failed to load; see `detail`.
    ProviderUnavailable,
}

/// Where the ONNX engines (Parakeet, Canary) run, for the settings performance card.
#[derive(Clone, Serialize, Type)]
pub struct OnnxAccelStatus {
    /// Whether the ONNX Runtime session uses the CUDA provider.
    pub cuda: bool,
    /// Why it runs on the CPU, when it does.
    pub fallback: Option<OnnxFallbackReason>,
    /// Loader error behind `ProviderUnavailable` (missing CUDA 12 / cuDNN 9 library, ...).
    pub detail: Option<String>,
    /// Libraries behind `RuntimeMissing`.
    pub missing_libs: Vec<String>,
    /// Size of the CUDA runtime download, in MB, when `RuntimeMissing`.
    pub runtime_download_mb: Option<u32>,
}

impl From<Result<(), stt::ort_accel::OrtFallback>> for OnnxAccelStatus {
    fn from(outcome: Result<(), stt::ort_accel::OrtFallback>) -> Self {
        use stt::ort_accel::OrtFallback;
        let mut missing_libs = Vec::new();
        let (fallback, detail) = match outcome {
            Ok(()) => (None, None),
            Err(OrtFallback::NoCudaBuild) => (Some(OnnxFallbackReason::NoCudaBuild), None),
            Err(OrtFallback::GpuOff) => (Some(OnnxFallbackReason::GpuOff), None),
            Err(OrtFallback::NoNvidia) => (Some(OnnxFallbackReason::NoNvidia), None),
            Err(OrtFallback::RuntimeMissing(libs)) => {
                missing_libs = libs;
                (Some(OnnxFallbackReason::RuntimeMissing), None)
            }
            Err(OrtFallback::ProviderUnavailable(e)) => {
                (Some(OnnxFallbackReason::ProviderUnavailable), Some(e))
            }
        };
        let runtime_download_mb = if missing_libs.is_empty() {
            None
        } else {
            stt::cuda_runtime::manifest().map(|m| m.download_mb())
        };
        Self {
            cuda: fallback.is_none(),
            fallback,
            detail,
            missing_libs,
            runtime_download_mb,
        }
    }
}

use stt::{capture_secs, EngineSlots, SttEngine};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};

// Worker-thread audio capture: stream opened in background thread, commands via mpsc channel.
// Eliminates PTT race conditions — start/stop are queued and processed after stream is ready.
pub(crate) struct AppState {
    audio_capture: Arc<Mutex<AudioCapture>>,
    engines: EngineSlots,
    config: Arc<Mutex<AppConfig>>,
    /// Timestamp of the hotkey press — used for [TIMING] logs
    pub recording_start_time: Arc<Mutex<Option<std::time::Instant>>>,
    last_stt_activity: Arc<std::sync::atomic::AtomicU64>,
    idle_watcher_shutdown: Arc<std::sync::atomic::AtomicBool>,
    /// Raised by Escape while a dictation is being transcribed: the pipeline drops
    /// the text instead of typing it. Cleared when the next session starts.
    pub(crate) cancel_requested: std::sync::atomic::AtomicBool,
    /// Release → text typed of the last dictation that reached the target window,
    /// in milliseconds; 0 until one has.
    pub(crate) last_latency_ms: std::sync::atomic::AtomicU32,
    /// The last dictations, kept locally so a failed paste loses nothing.
    pub(crate) history: Arc<history::HistoryStore>,
}

/// Everything `TextOutput` needs, read from the config in one go.
///
/// Named rather than a tuple because both fields would otherwise be positional at
/// three call sites, where swapping them would still compile.
pub(crate) struct PasteSettings {
    pub method: crate::config::PasteMethod,
    pub key_delay_ms: u32,
}

impl AppState {
    /// Paste settings, read together under a single lock.
    ///
    /// Reads the in-memory cache rather than settings.json: a per-paste disk read
    /// would also risk triggering a migration write from `AppConfig::load()`.
    /// Start of the current session for `[TIMING]` logs, or now if none was recorded.
    pub(crate) fn session_start(&self) -> std::time::Instant {
        self.recording_start_time
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or_else(std::time::Instant::now)
    }

    /// Record that a session starts now; returns that instant.
    pub(crate) fn mark_session_start(&self) -> std::time::Instant {
        let t0 = std::time::Instant::now();
        *self
            .recording_start_time
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(t0);
        t0
    }

    pub(crate) fn paste_settings(&self) -> PasteSettings {
        let config = self.config.lock().unwrap_or_else(|e| e.into_inner());
        PasteSettings {
            method: config.paste_method.clone(),
            key_delay_ms: config.key_delay_ms,
        }
    }

    /// Run the inference on `lane` (see `EngineSlots::lane_for_recording`) off the
    /// async runtime.
    async fn transcribe(
        &self,
        lane: stt::SttLane,
        padded_audio: Vec<f32>,
        prompt_for_whisper: Option<String>,
    ) -> Result<stt::Transcript, String> {
        let engines = self.engines.clone();
        let config = Arc::clone(&self.config);
        tokio::task::spawn_blocking(move || {
            engines.transcribe_blocking(&config, lane, padded_audio, prompt_for_whisper)
        })
        .await
        .map_err(|e| format!("Transcription task panicked: {}", e))?
    }
}

/// The two tray entries, kept so their text can follow the interface language
/// without rebuilding the tray.
struct TrayMenuItems {
    open_settings: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            audio_capture: Arc::new(Mutex::new(AudioCapture::new(16000))),
            engines: EngineSlots::default(),
            config: Arc::new(Mutex::new(AppConfig::load().unwrap_or_default())),
            recording_start_time: Arc::new(Mutex::new(None)),
            last_stt_activity: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            idle_watcher_shutdown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cancel_requested: std::sync::atomic::AtomicBool::new(false),
            last_latency_ms: std::sync::atomic::AtomicU32::new(0),
            history: Arc::new(history::HistoryStore::load(
                history::default_path()
                    .unwrap_or_else(|| std::env::temp_dir().join("karaoketyper-history.json")),
            )),
        }
    }
}

fn start_idle_watcher(state: &AppState) {
    use std::sync::atomic::Ordering;

    let engines = state.engines.clone();
    let config = state.config.clone();
    let last_activity = state.last_stt_activity.clone();
    let shutdown = state.idle_watcher_shutdown.clone();

    std::thread::spawn(move || {
        dev_log!("[IDLE_WATCHER] Started");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(10));

            if shutdown.load(Ordering::Relaxed) {
                dev_log!("[IDLE_WATCHER] Shutdown signal received");
                break;
            }

            let timeout_secs = {
                let cfg = config.lock().unwrap_or_else(|e| e.into_inner());
                cfg.model_unload_timeout.to_seconds()
            };

            let timeout_secs = match timeout_secs {
                Some(s) => s,
                None => continue, // Never timeout
            };

            let last = last_activity.load(Ordering::Relaxed);
            if last == 0 {
                continue; // No activity yet
            }

            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();

            if now - last >= timeout_secs && engines.unload_all() {
                dev_log!(
                    "[IDLE_WATCHER] Models unloaded after {}s idle",
                    timeout_secs
                );
            }
        }
    });
}

fn update_stt_activity(state: &AppState) {
    use std::sync::atomic::Ordering;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    state.last_stt_activity.store(now, Ordering::Relaxed);
}

/// Get D-Bus environment variables needed for PulseAudio/PipeWire/GNOME commands
/// when launched from .desktop file (where these might not be inherited)
#[cfg(target_os = "linux")]
pub(crate) fn get_dbus_env() -> (String, String) {
    let xdg_runtime = std::env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    let dbus_addr = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .unwrap_or_else(|_| format!("unix:path={}/bus", xdg_runtime));
    (xdg_runtime, dbus_addr)
}

/// Debug helper to save audio data as WAV file
fn save_debug_wav(audio_data: &[f32], path: &std::path::PathBuf) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };

    let mut writer =
        hound::WavWriter::create(path, spec).map_err(|e| format!("Failed to create WAV: {}", e))?;

    for &sample in audio_data {
        let sample_i16 = (sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
        writer
            .write_sample(sample_i16)
            .map_err(|e| format!("Failed to write sample: {}", e))?;
    }

    writer
        .finalize()
        .map_err(|e| format!("Failed to finalize WAV: {}", e))?;

    Ok(())
}

#[tauri::command]
#[specta::specta]
async fn init_stt(app_handle: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let config = {
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        config.clone()
    };

    app_handle
        .emit(
            "status-changed",
            StatusEvent {
                status: "initializing".to_string(),
                message: "Loading Whisper model...".to_string(),
            },
        )
        .ok();

    dev_log!(
        "[STT] Loading Whisper model: {} (language: {})",
        config.model,
        config.language
    );

    let engine = SttEngine::new(&config).map_err(|e| {
        let error_msg = e.to_string();

        if error_msg.contains("No model downloaded") || error_msg.contains("Model not found") {
            "No model downloaded. Download a model from Settings → STT Models.".to_string()
        } else if error_msg.contains("Failed to load model") {
            format!("Failed to load Whisper model: {}", error_msg)
        } else {
            error_msg
        }
    })?;

    dev_log!("[STT] ✓ {} engine initialized", engine.backend_name());
    state.engines.install_primary(engine);
    state.engines.sync_fast_lane(&state.config);

    // Initialize Voice Activity Detection (Silero VAD v4)
    {
        let vad_model_path = app_handle
            .path()
            .resolve(
                "models/silero_vad_v4.onnx",
                tauri::path::BaseDirectory::Resource,
            )
            .map_err(|e| format!("Failed to resolve VAD model path: {}", e))?;

        if vad_model_path.exists() {
            match vad::SileroVad::new(&vad_model_path, 0.3) {
                Ok(silero) => {
                    let smoothed = vad::SmoothedVad::new(Box::new(silero), 15, 15, 2);
                    let capture = state
                        .audio_capture
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    capture.set_vad(smoothed);
                    dev_log!("[VAD] ✓ Silero VAD v4 initialized (threshold: 0.3)");
                }
                Err(e) => {
                    dev_log!("[VAD] ⚠️ Failed to init VAD: {} — recording without VAD", e);
                }
            }
        } else {
            dev_log!(
                "[VAD] ⚠️ VAD model not found at {:?} — recording without VAD",
                vad_model_path
            );
        }
    }

    // Pre-open audio worker now so first PTT press is instant.
    // The worker thread handles ALSA enumeration (~2s) in the background.
    {
        let mut capture = state
            .audio_capture
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let device_name = {
            let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            config.audio_device_name.clone()
        };
        // Tell the overlay when the chosen microphone is missing and which one stands in.
        let notice_handle = app_handle.clone();
        capture.set_device_notifier(Arc::new(move |notice| {
            let _ = notice_handle.emit("audio-device", notice);
        }));
        dev_log!("[AUDIO] Spawning audio worker (pre-open)...");
        match capture.open_stream(device_name.as_deref()) {
            Ok(()) => dev_log!("[AUDIO] ✅ Audio worker spawned — stream opening in background"),
            Err(e) => dev_log!(
                "[AUDIO] ⚠️ Pre-open failed: {} — will retry on first PTT",
                e
            ),
        }
    }

    // Start idle watcher for model unloading
    update_stt_activity(&state);
    start_idle_watcher(&state);

    app_handle
        .emit(
            "status-changed",
            StatusEvent {
                status: "idle".to_string(),
                message: "Ready! Press your shortcut to dictate".to_string(),
            },
        )
        .ok();

    Ok(())
}

#[tauri::command]
#[specta::specta]
async fn check_ollama_status(
    state: State<'_, AppState>,
) -> Result<ollama_client::OllamaStatus, String> {
    let (url, model, enabled) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        (
            cfg.ollama_url
                .clone()
                .unwrap_or_else(|| "http://localhost:11434".to_string()),
            cfg.ollama_model
                .clone()
                .unwrap_or_else(|| "mistral".to_string()),
            cfg.ollama_enabled,
        )
    };

    let available = if enabled {
        ollama_client::check_ollama_available(&url).await
    } else {
        false
    };

    Ok(ollama_client::OllamaStatus {
        available,
        model,
        url,
    })
}

#[tauri::command]
#[specta::specta]
async fn start_recording(app_handle: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    do_start_recording(app_handle, &state).await
}

/// Helper function for start_recording - can be called from other modules.
///
/// Worker-thread architecture: `open_stream()` returns instantly (spawns a thread).
/// `start_recording()` sends a command that is queued and processed only after the
/// stream is ready. No race condition possible.
pub(crate) async fn do_start_recording(
    app_handle: AppHandle,
    state: &State<'_, AppState>,
) -> Result<(), String> {
    let t0 = state
        .recording_start_time
        .lock()
        .unwrap()
        .unwrap_or_else(std::time::Instant::now);
    dev_log!(
        "[TIMING] T+{}ms: do_start_recording() entered",
        t0.elapsed().as_millis()
    );

    // While on a stand-in, look for the preferred device off the async runtime and
    // outside the capture lock: pactl or a cpal enumeration can take a while.
    let preferred_present = if state
        .audio_capture
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .on_fallback()
    {
        let wanted = state
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .audio_device_name
            .clone();
        tokio::task::spawn_blocking(move || audio::preferred_device_present(wanted.as_deref()))
            .await
            .unwrap_or(false)
    } else {
        false
    };

    // Open worker if not already running, then send Start command
    let ready = {
        let mut capture = state
            .audio_capture
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // Claimed before anything looks at the stream: the reopen path below tears
        // the worker down, and doing that under a live dictation throws away
        // everything captured so far. The window is real — a worker is alive but
        // silent for the 1-2 s it spends enumerating the device — and the manual
        // record button in the main window can start a session the shortcut state
        // machine knows nothing about.
        capture.try_begin_session()?;

        let device_name = {
            let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            config.audio_device_name.clone()
        };
        // Safe only because of the claim above. Note the predicate is "cpal
        // reported a failure", not "the stream is not up yet": the second is also
        // true while a worker enumerates the device, and respawning then tears
        // down the worker that already holds this dictation.
        if audio::needs_reopen(
            capture.worker_alive(),
            capture.stream_failed(),
            capture.opened_device().as_deref(),
            device_name.as_deref(),
            capture.preferred_returned(preferred_present),
        ) {
            dev_log!(
                "[TIMING] T+{}ms: Spawning audio worker...",
                t0.elapsed().as_millis()
            );
            if let Err(e) = capture.open_stream(device_name.as_deref()) {
                capture.end_session();
                return Err(e);
            }
            dev_log!(
                "[TIMING] T+{}ms: Worker spawned (stream opening in background)",
                t0.elapsed().as_millis()
            );
        } else {
            dev_log!(
                "[TIMING] T+{}ms: Worker already running (instant)",
                t0.elapsed().as_millis()
            );
        }

        // Send Start command — queued in channel, processed after stream is ready
        match capture.start_recording() {
            Ok(ready) => ready,
            Err(e) => {
                capture.end_session();
                return Err(e);
            }
        }
    };

    dev_log!(
        "[TIMING] T+{}ms: Start command sent, waiting for the microphone",
        t0.elapsed().as_millis()
    );

    // "Recording" is only said once the mic delivers: before that, words spoken
    // after the cue would be lost on a cold (ALSA/Bluetooth) stream.
    let mut ready_rx = ready;
    let mut reopened = false;
    loop {
        let outcome = tokio::task::spawn_blocking(move || {
            ready_rx.recv_timeout(audio::STARTUP_STREAM_TIMEOUT)
        })
        .await
        .unwrap_or(Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
        let Err(failure) = outcome else { break };

        let mut capture = state
            .audio_capture
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !capture.session_in_flight() {
            // Stopped before the mic delivered: the stop path owns the outcome.
            return Err("Recording stopped before the microphone started".to_string());
        }
        // Disconnected while still claimed: the worker exited (idle close or a
        // lost device) just as the Start was queued. Reopen once.
        if failure == std::sync::mpsc::RecvTimeoutError::Disconnected && !reopened {
            reopened = true;
            dev_log!("[AUDIO] Worker exited under a queued Start — reopening");
            let device_name = state
                .config
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .audio_device_name
                .clone();
            let restarted = capture
                .open_stream(device_name.as_deref())
                .and_then(|()| capture.try_begin_session())
                .and_then(|()| capture.start_recording());
            match restarted {
                Ok(rx) => {
                    ready_rx = rx;
                    continue;
                }
                Err(e) => {
                    capture.end_session();
                    drop(capture);
                    emit_idle(&app_handle, "Microphone did not start");
                    return Err(e);
                }
            }
        }
        capture.end_session();
        drop(capture);
        emit_idle(&app_handle, "Microphone did not start");
        return Err("Microphone did not deliver audio in time".to_string());
    }
    dev_log!("[TIMING] T+{}ms: microphone live", t0.elapsed().as_millis());
    overlay_mic_live(&app_handle);
    spawn_mic_level_feed(&app_handle, Arc::clone(&state.audio_capture));

    let (activation, feedback) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        (
            cfg.shortcut_activation,
            cfg.audio_feedback_enabled
                .then_some(cfg.audio_feedback_volume),
        )
    };
    app_handle
        .emit(
            "status-changed",
            StatusEvent {
                status: "recording".to_string(),
                message: recording_status_message(activation).to_string(),
            },
        )
        .ok();

    // Played once the mic is live, without waiting for it: the user may start
    // speaking during the beep, and nothing recorded meanwhile is dropped.
    if let Some(vol) = feedback {
        audio_feedback::play_start_sound(vol);
    }
    Ok(())
}

/// How often the overlay meter is refreshed while recording (25 Hz).
const MIC_LEVEL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(40);

/// Identifies the current meter loop (see `spawn_mic_level_feed`).
static MIC_LEVEL_FEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Publish the input level to the overlay (`mic-level`, 0..=1) until the dictation
/// releases the capture. Reads an atomic the worker updates; never blocks it.
fn spawn_mic_level_feed(app_handle: &AppHandle, capture: Arc<Mutex<AudioCapture>>) {
    let Some(overlay) = app_handle.get_webview_window("overlay") else {
        return;
    };
    // A session started within one tick of the previous one ending would otherwise
    // keep the old loop alive next to the new one: only the latest feed runs.
    let feed = MIC_LEVEL_FEED.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn(async move {
        let started = std::time::Instant::now();
        // Bounded like the claim itself: a claim leaked by a dead caller must not
        // keep this loop alive for the rest of the process.
        while started.elapsed() < audio::MAX_DICTATION {
            let level = {
                let capture = capture.lock().unwrap_or_else(|e| e.into_inner());
                capture.session_in_flight().then(|| capture.level())
            };
            let Some(level) = level else { break };
            if MIC_LEVEL_FEED.load(std::sync::atomic::Ordering::SeqCst) != feed {
                break;
            }
            let _ = overlay.emit("mic-level", level);
            tokio::time::sleep(MIC_LEVEL_INTERVAL).await;
        }
    });
}

pub(crate) fn emit_idle(app_handle: &AppHandle, message: &str) {
    app_handle
        .emit(
            "status-changed",
            StatusEvent {
                status: "idle".to_string(),
                message: message.to_string(),
            },
        )
        .ok();
}

#[tauri::command]
#[specta::specta]
async fn stop_recording(
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    do_stop_recording(app_handle, &state).await
}

/// Helper function for stop_recording - can be called from other modules.
///
/// Worker-thread architecture: `stop_recording()` sends a `Cmd::Stop` to the worker,
/// which drains remaining samples and returns the buffer via a reply channel.
/// No race condition — the worker processes Start before Stop (channel ordering).
pub(crate) async fn do_stop_recording(
    app_handle: AppHandle,
    state: &State<'_, AppState>,
) -> Result<String, String> {
    // Whatever fails below, the UI must leave "processing".
    let result = stop_and_transcribe(&app_handle, state).await;
    if let Err(e) = &result {
        emit_idle(&app_handle, e);
    }
    result
}

/// Upper bound on one transcription: generous for a slow CPU (several times
/// real time) but finite, so a wedged engine cannot hold the app in Processing.
/// Trailing silence appended before transcription, in 16 kHz samples.
fn end_padding_for(engine: stt::EngineType) -> usize {
    match engine {
        stt::EngineType::Whisper => 16_000, // 1000 ms
        _ => 3_200,                         // 200 ms
    }
}

fn transcription_timeout(duration_secs: f32) -> std::time::Duration {
    let audio = if duration_secs.is_nan() {
        0.0
    } else {
        duration_secs.clamp(0.0, 3_600.0)
    };
    std::time::Duration::from_secs(60) + std::time::Duration::from_secs_f32(audio * 4.0)
}

/// Run `fut` with a deadline, turning the timeout into an error naming `what`.
pub(crate) async fn with_deadline<T>(
    what: &str,
    limit: std::time::Duration,
    fut: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(limit, fut)
        .await
        .unwrap_or_else(|_| Err(format!("{what} timed out after {}s", limit.as_secs())))
}

async fn stop_and_transcribe(
    app_handle: &AppHandle,
    state: &State<'_, AppState>,
) -> Result<String, String> {
    // Get t0 from AppState for timing
    let t0 = state
        .recording_start_time
        .lock()
        .unwrap()
        .unwrap_or_else(std::time::Instant::now);
    dev_log!(
        "[TIMING] T+{}ms: do_stop_recording() entered",
        t0.elapsed().as_millis()
    );

    app_handle
        .emit(
            "status-changed",
            StatusEvent {
                status: "processing".to_string(),
                message: "Processing speech...".to_string(),
            },
        )
        .ok();

    // Play stop sound (non-blocking, in separate thread)
    {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        if cfg.audio_feedback_enabled {
            let vol = cfg.audio_feedback_volume;
            audio_feedback::play_stop_sound(vol);
        }
    }

    dev_log!(
        "[TIMING] T+{}ms: sending Stop to audio worker...",
        t0.elapsed().as_millis()
    );

    // Send Stop command (non-blocking), then drop the Mutex before waiting.
    // This prevents holding the lock during the blocking recv (up to 5s).
    let stop_handle = {
        let capture = state
            .audio_capture
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        capture.stop_recording()?
    };
    // Mutex is released — wait for the worker's reply off the async runtime.
    let audio_data = tokio::task::spawn_blocking(move || stop_handle.wait())
        .await
        .map_err(|e| format!("Audio stop task panicked: {e}"))??;

    // Raw capture length is what the hybrid routing compares against the threshold;
    // the padding added below is silence and must not count.
    let duration_secs = capture_secs(audio_data.len());
    dev_log!(
        "[TIMING] T+{}ms: audio capture stopped, got {} samples ({:.2}s)",
        t0.elapsed().as_millis(),
        audio_data.len(),
        duration_secs
    );

    // DEBUG: Save audio to file for inspection (dev builds only)
    #[cfg(debug_assertions)]
    {
        let debug_path = std::env::temp_dir().join("karaoketyper_debug.wav");
        if let Err(e) = save_debug_wav(&audio_data, &debug_path) {
            dev_log!("[DEBUG] Failed to save debug WAV: {}", e);
        } else {
            dev_log!(
                "[DEBUG] Audio saved to: {} ({} samples, {:.2}s)",
                debug_path.display(),
                audio_data.len(),
                duration_secs
            );
        }
    }

    // Checked before the emptiness test: the VAD drops digital silence, so a muted
    // microphone would otherwise read as a generic "no audio".
    let peak = state
        .audio_capture
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .session_peak();
    if audio::is_digital_silence(peak) {
        dev_log!("[AUDIO] The microphone sent only digital silence — nothing to transcribe");
        app_handle
            .emit("mic-silent", audio::MicSilentEvent { duration_secs })
            .ok();
        return Err("No audio captured: the microphone sent only silence".to_string());
    }

    if audio_data.is_empty() {
        return Err("No audio captured".to_string());
    }

    dev_log!(
        "[TIMING] T+{}ms: starting transcription...",
        t0.elapsed().as_millis()
    );

    // Routed here rather than inside `transcribe` so the padding and the overlay can
    // follow the engine that is about to run.
    let lane = state
        .engines
        .lane_for_recording(&state.config, duration_secs);
    let routed_engine = match lane {
        stt::SttLane::FastParakeet => stt::EngineType::Parakeet,
        stt::SttLane::Primary => {
            state
                .config
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stt_backend
        }
    };

    // Add silence padding at START and END to prevent Whisper from cutting off words
    // START padding: compensates for CPAL stream startup delay
    // END padding: Whisper truncates the last words without a long one; Canary and
    // Parakeet (encoder-decoder on ONNX) instead make up a sentence out of a second
    // of digital silence, so they get a short tail only.
    let start_padding_samples = 3200; // 200ms at 16kHz (covers pipeline startup delay)
    let end_padding_samples = end_padding_for(routed_engine);

    let mut padded_audio =
        Vec::with_capacity(start_padding_samples + audio_data.len() + end_padding_samples);

    // Add silence at START (compensates for pipeline startup delay)
    padded_audio.extend(std::iter::repeat_n(0.0f32, start_padding_samples));
    // Add actual audio
    padded_audio.extend_from_slice(&audio_data);
    // Add silence at END
    padded_audio.extend(std::iter::repeat_n(0.0f32, end_padding_samples));

    dev_log!(
        "[TIMING] T+{}ms: added {}ms start + {}ms end padding ({} -> {} samples)",
        t0.elapsed().as_millis(),
        start_padding_samples * 1000 / 16000,
        end_padding_samples * 1000 / 16000,
        audio_data.len(),
        padded_audio.len()
    );

    // The raw capture has been copied into padded_audio and is not read again. Dropping
    // it here rather than at the end of the function halves the Rust-side peak across
    // the seconds of inference, and is what lets the trim at the end actually hand
    // those pages back instead of finding the buffer still alive.
    drop(audio_data);

    // Update STT activity timestamp (for idle watcher)
    update_stt_activity(state);

    // Read text processing config before entering spawn_blocking
    let (custom_words, custom_words_threshold, filler_removal, stutter_collapse, language) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        (
            cfg.custom_words.clone(),
            cfg.custom_words_threshold,
            cfg.filler_removal_enabled,
            cfg.stutter_collapse_enabled,
            cfg.language.clone(),
        )
    };

    // Build initial_prompt from custom words to bias Whisper recognition
    let initial_prompt = text_processing::build_initial_prompt(&custom_words, &language);
    let prompted_count = text_processing::prompted_word_count(&custom_words, &language);

    let prompt_for_whisper = if initial_prompt.is_empty() {
        None
    } else {
        Some(initial_prompt.clone())
    };
    if let Some(overlay) = app_handle.get_webview_window("overlay") {
        let _ = overlay.emit(
            "overlay-engine",
            session_feedback::engine_label(routed_engine),
        );
    }
    let prompt_sent = prompt_for_whisper.is_some();
    let stt::Transcript {
        text: transcription,
        engine,
    } = with_deadline(
        "Transcription",
        transcription_timeout(duration_secs),
        state.transcribe(lane, padded_audio, prompt_for_whisper),
    )
    .await?;
    // Only Whisper reads the prompt; Parakeet and Canary ignore it.
    let prompted = prompt_sent && engine == stt::EngineType::Whisper;
    let prompted_words = &custom_words[..if prompted { prompted_count } else { 0 }];
    // On silence, a prompted Whisper can answer with the vocabulary list itself.
    let transcription =
        if prompted && text_processing::echoes_vocabulary(&transcription, prompted_words) {
            dev_log!("[TEXT] Transcript only repeats the vocabulary prompt — dropped");
            String::new()
        } else {
            transcription
        };

    // Update activity again after transcription
    update_stt_activity(state);

    dev_log!(
        "[TIMING] T+{}ms: transcription complete: '{}'",
        t0.elapsed().as_millis(),
        transcription
    );

    // Apply text processing pipeline: filler removal → stutter collapse → custom words.
    // Words Whisper already got in its prompt skip the fuzzy pass (it would only
    // second-guess the decoder); the rest, and every word for other engines, keep it.
    let transcription = {
        let processed = text_processing::process_transcription(
            &transcription,
            &custom_words[prompted_words.len()..],
            &language,
            custom_words_threshold,
            filler_removal,
            stutter_collapse,
        );
        if processed != transcription {
            dev_log!(
                "[TEXT] Post-processing: '{}' → '{}'",
                transcription,
                processed
            );
        }
        processed
    };

    // Optional Ollama post-processing for spelling/grammar correction
    let final_text = {
        let (ollama_enabled, ollama_url, ollama_model, language) = {
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            (
                cfg.ollama_enabled,
                cfg.ollama_url
                    .clone()
                    .unwrap_or_else(|| "http://localhost:11434".to_string()),
                cfg.ollama_model
                    .clone()
                    .unwrap_or_else(|| "mistral".to_string()),
                cfg.language.clone(),
            )
        };
        if ollama_enabled && !transcription.is_empty() {
            dev_log!("[OLLAMA] Correcting text with model '{}'...", ollama_model);
            match ollama_client::correct_text(&ollama_url, &ollama_model, &language, &transcription)
                .await
            {
                Ok(corrected) => {
                    if corrected != transcription {
                        dev_log!("[OLLAMA] Corrected: '{}' -> '{}'", transcription, corrected);
                    }
                    corrected
                }
                Err(e) => {
                    dev_log!("[OLLAMA] ⚠️ Correction failed: {} — using original text", e);
                    transcription
                }
            }
        } else {
            transcription
        }
    };

    app_handle
        .emit(
            "status-changed",
            StatusEvent {
                status: "idle".to_string(),
                message: "Ready! Press your shortcut to dictate".to_string(),
            },
        )
        .ok();

    // The pipeline has just dropped its large transient buffers (captured PCM, padded
    // copy, engine scratch); hand the cached pages back to the OS rather than letting
    // them sit in the allocators until they get swapped out. Off-thread: it is a
    // syscall-heavy millisecond, not something to run on a tokio worker.
    tokio::task::spawn_blocking(memory::trim_freed_memory);

    Ok(final_text)
}

#[tauri::command]
#[specta::specta]
async fn type_text(text: String, app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    do_type_text(text, &app, state.paste_settings()).await
}

/// Helper function for type_text - can be called from other modules
pub(crate) async fn do_type_text(
    text: String,
    app_handle: &AppHandle,
    settings: PasteSettings,
) -> Result<(), String> {
    // type_text() runs a chain of blocking thread::sleep + subprocess calls;
    // offload it to a blocking thread so it never stalls a tokio worker.
    let app = app_handle.clone();
    tokio::task::spawn_blocking(move || {
        let mut output = TextOutput::new(settings.key_delay_ms.into(), settings.method, &app)?;
        output.type_text(&text)
    })
    .await
    .map_err(|e| format!("Typing task panicked: {}", e))?
}

#[tauri::command]
#[specta::specta]
async fn show_settings(app: AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("settings") {
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
    }
    Ok(())
}

const OVERLAY_WIDTH: f64 = 340.0;
const OVERLAY_HEIGHT: f64 = 80.0;
/// Gap between the top edge of the monitor and the overlay window.
const OVERLAY_TOP_MARGIN: f64 = 20.0;

/// Length of the overlay's fade-out. The same animation is described in two other
/// places that must agree: `FADE_OUT_MS` in src/components/RecordingOverlay.tsx and
/// the `.overlay-pill` transition in src/styles/overlay.css.
const OVERLAY_FADE_OUT_MS: u64 = 180;

/// How long a closing state ("done", "cancelled") stays before the overlay fades out.
const OVERLAY_FLASH_MS: u64 = 700;

/// How long a dictation error stays on screen before the overlay fades out.
const OVERLAY_ERROR_MS: u64 = 4_000;

/// Whether the overlay window is built resizable. On X11 it must be: tao turns
/// resizing off on the first map, and GTK then sizes a non-resizable window to its
/// content's natural size (WebKitWebView reports 200 px), so the window outgrows the
/// box its position was computed for (Handy c530a49c). It has no decorations, so the
/// user gains no handle to resize it.
fn overlay_resizable() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::env::var("XDG_SESSION_TYPE").map_or(true, |s| s != "wayland")
            && std::env::var_os("WAYLAND_DISPLAY").is_none()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Top-centre of `monitor`, in logical pixels, where the overlay window goes.
fn overlay_position(monitor: &tauri::Monitor) -> tauri::LogicalPosition<f64> {
    let scale = monitor.scale_factor();
    let pos = monitor.position();
    let width = f64::from(monitor.size().width) / scale;
    tauri::LogicalPosition {
        x: f64::from(pos.x) / scale + (width - OVERLAY_WIDTH) / 2.0,
        y: f64::from(pos.y) / scale + OVERLAY_TOP_MARGIN,
    }
}

/// Create the overlay window once, hidden, at startup (like Handy): showing it on a
/// key press then costs a map, never a webview load.
fn create_overlay_window(app_handle: &AppHandle) {
    use tauri::WebviewWindowBuilder;

    let url = if cfg!(debug_assertions) {
        // Dev mode: Vite serves overlay.html
        tauri::WebviewUrl::External("http://localhost:1420/overlay.html".parse().unwrap())
    } else {
        // Production: built overlay.html in dist
        tauri::WebviewUrl::App("overlay.html".into())
    };

    let mut builder = WebviewWindowBuilder::new(app_handle, "overlay", url)
        .title("Recording")
        .resizable(overlay_resizable())
        .inner_size(OVERLAY_WIDTH, OVERLAY_HEIGHT)
        .shadow(false)
        .maximizable(false)
        .minimizable(false)
        .closable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        // `focused(false)` is only the initial state: every `show()` can hand the
        // window the focus again, and a compositor that does (GNOME Wayland) takes
        // it away from whatever the user was dictating into — the paste then lands
        // in the wrong place. `focusable(false)` makes it permanent. The cancel
        // button still receives its click: a click does not need the focus.
        .focusable(false)
        .focused(false)
        .visible(false);

    #[cfg(not(target_os = "macos"))]
    {
        builder = builder.transparent(true);
    }

    if let Ok(Some(monitor)) = app_handle.primary_monitor() {
        let at = overlay_position(&monitor);
        builder = builder.position(at.x, at.y);
    }

    match builder.build() {
        Ok(_window) => {
            // X11: without this the window manager activates the overlay when it
            // maps, and steals the focus from the target window (Handy d2ee8717).
            #[cfg(target_os = "linux")]
            if let Ok(gtk_window) = _window.gtk_window() {
                use gtk::prelude::GtkWindowExt;
                gtk_window.set_focus_on_map(false);
            }
            dev_log!(
                "[OVERLAY] Window created successfully (hidden, {}x{})",
                OVERLAY_WIDTH,
                OVERLAY_HEIGHT
            );
        }
        Err(e) => {
            dev_log!("[OVERLAY] Failed to create overlay window: {}", e);
        }
    }
}

/// Bumped by every `show_overlay_with_state`; a delayed hide only applies if nothing
/// showed the overlay again since it was scheduled.
static OVERLAY_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The monitor under the mouse pointer, asked of the windowing system in-process.
/// Wayland exposes no global pointer position: the primary monitor then.
fn cursor_monitor(app: &AppHandle) -> Option<tauri::Monitor> {
    app.cursor_position()
        .ok()
        .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
}

/// Put the overlay in `state` and make sure it is on screen.
///
/// On the key press path: nothing here may spawn a process or wait on I/O. The
/// state goes out before the map, so the first frame shown already carries it.
pub(crate) fn show_overlay_with_state(app: &AppHandle, state: &str) {
    OVERLAY_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let Some(window) = app.get_webview_window("overlay") else {
        return;
    };
    let _ = window.emit("show-overlay", state);
    // Placed only when it appears: an overlay already up never jumps mid-session.
    if !window.is_visible().unwrap_or(false) {
        if let Some(monitor) = cursor_monitor(app) {
            let _ = window.set_position(overlay_position(&monitor));
        }
        let _ = window.show();
    }
}

/// The microphone delivers: the overlay goes from "starting" to "listening".
pub(crate) fn overlay_mic_live(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("overlay") {
        let _ = window.emit("overlay-mic-live", ());
    }
}

/// Hide overlay: emit hide-overlay (triggers the CSS fade-out), then hide the
/// window once the fade-out is over.
pub(crate) fn hide_overlay_animated(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("overlay") {
        // Captured before the emit: a show racing in after this point must win.
        let generation = OVERLAY_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
        let _ = window.emit("hide-overlay", ());
        // Unless a new session showed the overlay again meanwhile (a press
        // remembered during the pipeline starts recording as this one fades out).
        let window_clone = window.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(OVERLAY_FADE_OUT_MS)).await;
            if OVERLAY_GENERATION.load(std::sync::atomic::Ordering::SeqCst) == generation {
                let _ = window_clone.hide();
            }
        });
    }
}

/// Show `state` for `millis`, then fade the overlay out — unless a new session took
/// the overlay over meanwhile.
pub(crate) fn flash_overlay(app: &AppHandle, state: &str, millis: u64) {
    show_overlay_with_state(app, state);
    let generation = OVERLAY_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(millis)).await;
        if OVERLAY_GENERATION.load(std::sync::atomic::Ordering::SeqCst) == generation {
            hide_overlay_animated(&app);
        }
    });
}

/// A dictation reached its end: "done" (typed) or "cancelled", briefly — only on an
/// overlay still on screen. Linux hides it before pasting, and showing it again
/// there hands it the keyboard focus on GNOME Wayland (which ignores `focusable`):
/// the keys typed right after the dictation would land in the overlay.
pub(crate) fn flash_overlay_outcome(app: &AppHandle, state: &str) {
    let visible = app
        .get_webview_window("overlay")
        .is_some_and(|w| w.is_visible().unwrap_or(false));
    if visible {
        flash_overlay(app, state, OVERLAY_FLASH_MS);
    }
}

/// Show `error` in the overlay, then fade it out after `OVERLAY_ERROR_MS`.
pub(crate) fn show_overlay_error(app: &AppHandle, error: session_feedback::OverlayError) {
    dev_log!("[OVERLAY] Error shown: {:?}", error);
    if let Some(window) = app.get_webview_window("overlay") {
        // Before the state change, so the error state never renders without its text.
        let _ = window.emit("overlay-error", error);
    }
    flash_overlay(app, "error", OVERLAY_ERROR_MS);
}

/// Hide the overlay at once, without the fade-out. The event still has to be emitted:
/// it is what tells the webview to tear down its content — without it the overlay keeps
/// running its infinite animations forever behind a hidden window.
pub(crate) fn hide_overlay_now(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("overlay") {
        let _ = window.emit("hide-overlay", ());
        let _ = window.hide();
    }
}

/// Stop the dictation in progress from the overlay's cancel button, exactly as
/// Escape does.
#[tauri::command]
#[specta::specta]
fn cancel_dictation(app: AppHandle) {
    shortcut_session::cancel_active(&app);
}

#[tauri::command]
#[specta::specta]
async fn show_overlay(app: AppHandle) -> Result<(), String> {
    show_overlay_with_state(&app, "recording");
    Ok(())
}

#[tauri::command]
#[specta::specta]
async fn hide_overlay(app: AppHandle) -> Result<(), String> {
    hide_overlay_animated(&app);
    Ok(())
}

#[derive(Clone, Serialize, Type)]
struct StatusEvent {
    status: String,
    message: String,
}

/// How to end a recording, phrased for the active shortcut mode: the historical
/// push-to-talk releases, toggle needs a second press, hold-or-toggle accepts either.
fn recording_status_message(mode: ShortcutActivation) -> &'static str {
    match mode {
        ShortcutActivation::Hold => "Recording... release to stop",
        ShortcutActivation::Toggle => "Recording... press again to stop",
        ShortcutActivation::HoldOrToggle => "Recording... release or press again to stop",
    }
}

#[tauri::command]
#[specta::specta]
async fn load_settings(state: State<'_, AppState>) -> Result<AppConfig, String> {
    let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
    Ok(config.clone())
}

#[tauri::command]
#[specta::specta]
async fn save_settings(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    mut new_config: AppConfig,
) -> Result<(), String> {
    // The window never sends this flag; whatever it saves is already a current choice.
    new_config.custom_words_threshold_migrated = true;
    let (
        old_shortcut,
        old_device,
        old_model,
        old_language,
        old_model_path,
        old_use_gpu,
        old_backend,
        old_ui_language,
    ) = {
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        (
            config.shortcut.clone(),
            config.audio_device_name.clone(),
            config.model.clone(),
            config.language.clone(),
            config.model_path.clone(),
            config.use_gpu,
            config.stt_backend,
            config.ui_language,
        )
    };

    new_config.save()?;

    {
        let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        *config = new_config.clone();
    }

    // The interface language drives three things that each hold their own copy of
    // it: the backend's own messages, the tray (built once at startup), and the
    // windows, which are told rather than polled so an open Settings window and
    // the overlay switch together.
    if old_ui_language != new_config.ui_language {
        i18n::set_current(new_config.ui_language);
        if let Some(tray) = app_handle.try_state::<TrayMenuItems>() {
            let _ = tray.open_settings.set_text(i18n::msg::tray_settings());
            let _ = tray.quit.set_text(i18n::msg::tray_quit());
        }
        tray_language::relabel(&app_handle);
        let _ = app_handle.emit("ui-language-changed", new_config.ui_language.code());
    }

    if old_shortcut != new_config.shortcut {
        update_global_shortcut(&app_handle, &old_shortcut, &new_config.shortcut)?;
        // Evdev listener holds its own parsed HotkeyConfig — reconfigure it in
        // place so the new shortcut takes effect without needing a restart.
        #[cfg(target_os = "linux")]
        evdev_listener::reconfigure(&new_config.shortcut);
    }

    // Re-open audio worker on new device if device changed
    if old_device != new_config.audio_device_name {
        let device_name = new_config.audio_device_name.clone();
        let mut capture = state
            .audio_capture
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Not under a live dictation: closing the worker here would drop everything
        // it has captured, with nothing to tell the user why their text came back
        // truncated. The next dictation opens the new device (`needs_reopen`).
        if capture.session_in_flight() {
            dev_log!(
                "[AUDIO] Device change to {:?} deferred: a dictation is in flight",
                device_name
            );
        } else {
            // close_stream() shuts down the old worker thread
            capture.close_stream();
            match capture.open_stream(device_name.as_deref()) {
                Ok(()) => dev_log!(
                    "[AUDIO] ✅ Audio worker re-spawned on new device: {:?}",
                    device_name
                ),
                Err(e) => dev_log!(
                    "[AUDIO] ⚠️ Worker re-spawn failed: {} — will retry on next PTT",
                    e
                ),
            }
        }
    }

    if old_language != new_config.language {
        tray_language::sync(&app_handle, &new_config.language);
    }

    // Re-init STT engine if backend, model, language, or GPU setting changed
    let stt_needs_reload = old_backend != new_config.stt_backend
        || old_model != new_config.model
        || old_language != new_config.language
        // Canary on "auto" runs in the interface language (`engine_language`).
        || (new_config.stt_backend == stt::EngineType::Canary
            && old_ui_language != new_config.ui_language)
        || old_model_path != new_config.model_path
        || old_use_gpu != new_config.use_gpu;
    if stt_needs_reload {
        dev_log!(
            "[STT] Settings changed — reloading engine (model: {}, lang: {})",
            new_config.model,
            new_config.language
        );
        let _ = reload_primary_engine(&state.engines, new_config.clone()).await;
        spawn_cuda_runtime_auto_install(app_handle.clone());
    }

    // After the reload so the warm-up is not skipped behind the inference guard.
    state.engines.sync_fast_lane(&state.config);

    Ok(())
}

/// Release-then-load the primary engine off the async runtime (a multi-GB load).
/// Failure is logged, not returned: the settings are already saved, and the next
/// dictation retries the load lazily. True when the new engine is in place.
async fn reload_primary_engine(engines: &EngineSlots, config: AppConfig) -> bool {
    let engines = engines.clone();
    let outcome = tokio::task::spawn_blocking(move || engines.replace_primary(&config))
        .await
        .map_err(|e| format!("reload task panicked: {}", e))
        .and_then(|r| r);
    match outcome {
        Ok(()) => {
            dev_log!("[STT] ✅ Engine reloaded successfully");
            true
        }
        Err(e) => {
            dev_log!(
                "[STT] ⚠️ Engine reload failed: {} — will retry on next dictation",
                e
            );
            false
        }
    }
}

/// Check if a shortcut string contains a mouse button (which Tauri's global shortcut doesn't support)
fn is_mouse_shortcut(shortcut: &str) -> bool {
    let lower = shortcut.to_lowercase();
    lower.contains("mouse") || lower.contains("btn_")
}

fn update_global_shortcut(
    app_handle: &AppHandle,
    old_shortcut: &str,
    new_shortcut: &str,
) -> Result<(), String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;

    // Try to unregister the old shortcut (ignore errors if it was a mouse shortcut)
    if !is_mouse_shortcut(old_shortcut) {
        let _ = app_handle.global_shortcut().unregister(old_shortcut);
    }

    // If the new shortcut is a mouse button, don't register with Tauri's global shortcut
    // On Linux, evdev handles mouse button detection directly
    if is_mouse_shortcut(new_shortcut) {
        dev_log!(
            "[SHORTCUT] Mouse button shortcut '{}' - handled by evdev, skipping Tauri registration",
            new_shortcut
        );
        return Ok(());
    }

    // For keyboard shortcuts, register with Tauri's global shortcut system
    // Note: This is mainly used for the overlay toggle, not for push-to-talk
    // Push-to-talk is handled by evdev on Linux for better Wayland compatibility
    dev_log!(
        "[SHORTCUT] Registering keyboard shortcut '{}' with Tauri",
        new_shortcut
    );

    // We don't actually need to register push-to-talk shortcuts with Tauri
    // because evdev handles them. This function is kept for compatibility
    // but we skip the actual registration to avoid errors.
    // The overlay toggle uses F10 which is registered in setup().

    Ok(())
}

/// Transcribe audio data received from the frontend (Web Audio API)
/// This is the new approach that works reliably with PipeWire
#[tauri::command]
#[specta::specta]
async fn transcribe_audio(
    state: State<'_, AppState>,
    audio_data: Vec<f32>,
) -> Result<String, String> {
    dev_log!(
        "[TRANSCRIBE] Received {} samples from frontend",
        audio_data.len()
    );

    if audio_data.is_empty() {
        return Err("No audio data received".to_string());
    }

    let duration_secs = capture_secs(audio_data.len());
    dev_log!("[TRANSCRIBE] Audio duration: {:.2}s", duration_secs);

    // Add 1 second of silence at the END to prevent Whisper from cutting off last words
    let padding_samples = 16000; // 1s at 16kHz (increased for better end capture)
    let orig_len = audio_data.len();
    let mut padded_audio = audio_data; // move (no clone); reserve the tail once
    padded_audio.reserve(padding_samples);
    padded_audio.extend(std::iter::repeat_n(0.0f32, padding_samples));
    dev_log!(
        "[TRANSCRIBE] Added {}ms padding at end ({} -> {} samples)",
        padding_samples * 1000 / 16000,
        orig_len,
        padded_audio.len()
    );

    // Build initial_prompt from custom words
    let initial_prompt = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        text_processing::build_initial_prompt(&cfg.custom_words, &cfg.language)
    };
    let prompt_for_whisper = if initial_prompt.is_empty() {
        None
    } else {
        Some(initial_prompt)
    };

    let lane = state
        .engines
        .lane_for_recording(&state.config, duration_secs);
    let transcription = with_deadline(
        "Transcription",
        transcription_timeout(duration_secs),
        state.transcribe(lane, padded_audio, prompt_for_whisper),
    )
    .await?
    .text;

    dev_log!("[TRANSCRIBE] Result: '{}'", transcription);

    // Same buffer churn as do_stop_recording — this path allocates the padded audio
    // and the engine scratch too, so it needs the same sweep.
    tokio::task::spawn_blocking(memory::trim_freed_memory);

    Ok(transcription)
}

#[tauri::command]
#[specta::specta]
fn check_evdev_permissions() -> bool {
    use std::path::Path;
    let rules_file = Path::new("/etc/udev/rules.d/70-karaoketyper.rules");
    rules_file.exists()
}

#[tauri::command]
#[specta::specta]
async fn install_evdev_permissions(app_handle: AppHandle) -> Result<String, String> {
    use tauri_plugin_shell::ShellExt;

    dev_log!("[EVDEV INSTALL] Starting installation...");

    let script_path = std::env::current_dir()
        .map_err(|e| format!("Failed to get current directory: {}", e))?
        .parent()
        .ok_or("Failed to get parent directory")?
        .join("install-permissions.sh");

    if !script_path.exists() {
        return Err(format!(
            "Installation script not found at: {}",
            script_path.display()
        ));
    }

    dev_log!("[EVDEV INSTALL] Running script: {}", script_path.display());

    let shell = app_handle.shell();

    match shell
        .command("pkexec")
        .args(["sh", script_path.to_str().unwrap()])
        .output()
        .await
    {
        Ok(output) => {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout).to_string();
                dev_log!("[EVDEV INSTALL] Success: {}", stdout);
                Ok(
                    "evdev permissions installed successfully! Please restart the application."
                        .to_string(),
                )
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                dev_log!("[EVDEV INSTALL] Failed: {}", stderr);
                Err(format!("Installation failed: {}", stderr))
            }
        }
        Err(e) => {
            dev_log!("[EVDEV INSTALL] Command error: {}", e);
            Err(format!("Failed to execute installation: {}", e))
        }
    }
}

/// Check if keyboard input permissions are available (cross-platform)
#[tauri::command]
#[specta::specta]
fn check_keyboard_permissions() -> bool {
    // On Windows/macOS: always true (no special permissions needed)
    // On Linux: check if user has input group membership
    #[cfg(target_os = "linux")]
    {
        keyboard_listener::check_linux_permissions().is_ok()
    }

    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// Check if uinput is available for text output (Linux only)
#[tauri::command]
#[specta::specta]
fn check_uinput_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::fs::OpenOptions;
        // Try to open /dev/uinput for writing
        OpenOptions::new().write(true).open("/dev/uinput").is_ok()
    }

    #[cfg(not(target_os = "linux"))]
    {
        // On other platforms, we use enigo which doesn't need special permissions
        true
    }
}

/// Log message from frontend to Rust console
#[tauri::command]
#[specta::specta]
fn log_from_frontend(message: String) {
    dev_log!("[FRONTEND] {}", message);
}

/// Get system information for Settings UI
#[tauri::command]
#[specta::specta]
async fn get_system_info() -> Result<SystemInfo, String> {
    let os_name = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    #[cfg(target_os = "linux")]
    let display_server =
        std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string());
    #[cfg(not(target_os = "linux"))]
    let display_server = "native".to_string();

    #[cfg(target_os = "linux")]
    let desktop_env =
        std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".to_string());
    #[cfg(not(target_os = "linux"))]
    let desktop_env = "native".to_string();

    Ok(SystemInfo {
        os: os_name.to_string(),
        arch: arch.to_string(),
        display_server,
        desktop_environment: desktop_env,
    })
}

/// Get GPU acceleration status for Settings UI
#[tauri::command]
#[specta::specta]
fn get_gpu_info() -> Result<GpuInfo, String> {
    let result = gpu::detect_gpu();
    let failure_count = stt::gpu_health::get_gpu_failure_count();
    let disabled_by_failures = stt::gpu_health::is_gpu_disabled_by_failures();

    let recommended_model = result
        .vram_mb
        .map(|vram| gpu::recommended_model_for_vram(vram).to_string());

    Ok(GpuInfo {
        available: result.available,
        backend: result.backend,
        device_name: result.device_name,
        failure_count,
        disabled_by_failures,
        vram_mb: result.vram_mb,
        recommended_model,
    })
}

/// The transcription history as Settings shows it.
#[tauri::command]
#[specta::specta]
fn get_history(state: State<'_, AppState>) -> history::HistoryView {
    state.history.view()
}

/// Put one history entry on the clipboard.
#[tauri::command]
#[specta::specta]
fn copy_history_entry(id: u32, app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let text = state
        .history
        .text(id)
        .ok_or_else(|| "History entry not found".to_string())?;
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
fn delete_history_entry(id: u32, state: State<'_, AppState>) -> Result<(), String> {
    state.history.delete(id)
}

#[tauri::command]
#[specta::specta]
fn clear_history(state: State<'_, AppState>) -> Result<(), String> {
    state.history.clear()
}

/// Turn the history on or off; off also erases it.
#[tauri::command]
#[specta::specta]
fn set_history_enabled(enabled: bool, state: State<'_, AppState>) -> Result<(), String> {
    state.history.set_enabled(enabled)
}

/// Engine, compute device and last measured latency, for the settings footer.
#[tauri::command]
#[specta::specta]
fn get_runtime_status(state: State<'_, AppState>) -> RuntimeStatus {
    let (engine, model, use_gpu) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        (cfg.stt_backend, cfg.model.clone(), cfg.use_gpu)
    };
    let model = match engine {
        stt::EngineType::Whisper => model,
        other => other.display_name().to_string(),
    };
    let gpu = session_feedback::runs_on_gpu(
        engine,
        use_gpu,
        cfg!(any(feature = "gpu-vulkan", feature = "gpu-metal")),
        stt::gpu_health::is_gpu_disabled_by_failures(),
        stt::ort_accel::cuda_active(),
    );
    let latency = state
        .last_latency_ms
        .load(std::sync::atomic::Ordering::Relaxed);
    RuntimeStatus {
        engine: session_feedback::engine_label(engine).to_string(),
        model,
        gpu,
        last_latency_ms: (latency > 0).then_some(latency),
    }
}

/// Get current GPU status (mode, failures, etc.)
#[tauri::command]
#[specta::specta]
fn get_gpu_status() -> Result<GpuStatus, String> {
    let failure_count = stt::gpu_health::get_gpu_failure_count();
    let disabled = stt::gpu_health::is_gpu_disabled_by_failures();

    // Determine current mode based on failure state
    let (mode, fallback_reason) = if disabled {
        (
            "cpu".to_string(),
            Some(format!(
                "GPU auto-disabled after {} consecutive failures",
                failure_count
            )),
        )
    } else {
        // Without active engine context, we report based on compile-time features
        let gpu_compiled = cfg!(feature = "gpu-vulkan") || cfg!(feature = "gpu-metal");
        if gpu_compiled {
            ("gpu".to_string(), None)
        } else {
            (
                "cpu".to_string(),
                Some("GPU not compiled in this build".to_string()),
            )
        }
    };

    Ok(GpuStatus {
        mode,
        device_name: None,
        fallback_reason,
        failure_count,
    })
}

/// Execution provider the ONNX engines (Parakeet, Canary) get for `use_gpu`, with the
/// reason when it is the CPU. The first call loads the CUDA provider to find out,
/// hence the blocking pool.
#[tauri::command]
#[specta::specta]
async fn get_onnx_accel_status(use_gpu: bool) -> Result<OnnxAccelStatus, String> {
    tauri::async_runtime::spawn_blocking(move || stt::ort_accel::status(use_gpu).into())
        .await
        .map_err(|e| e.to_string())
}

/// Name the CUDA runtime download is registered under, for `cancel_model_download`.
const CUDA_RUNTIME_DOWNLOAD: &str = "cuda-runtime";

/// Set when the user cancelled the CUDA runtime download: no automatic restart in
/// this session (the Performance card still offers it).
static CUDA_RUNTIME_DECLINED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Last progress of the CUDA runtime download, so a settings window opened
/// mid-download shows it at once.
static CUDA_RUNTIME_PROGRESS: Mutex<Option<model_downloader::DownloadProgress>> = Mutex::new(None);

fn emit_cuda_runtime_progress(app: &AppHandle, progress: model_downloader::DownloadProgress) {
    *CUDA_RUNTIME_PROGRESS
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(progress.clone());
    let _ = app.emit("cuda-runtime-progress", progress);
}

/// Start the CUDA runtime download in the background when Parakeet/Canary is the
/// engine, GPU acceleration is on, an NVIDIA card is there and the CUDA provider
/// fails only for want of the CUDA 12 / cuDNN 9 libraries. Never blocks: the
/// engine keeps running on the CPU meanwhile.
fn spawn_cuda_runtime_auto_install(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let (backend, use_gpu) = {
            let state = app.state::<AppState>();
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            (cfg.stt_backend, cfg.use_gpu)
        };
        if !matches!(backend, stt::EngineType::Parakeet | stt::EngineType::Canary)
            || CUDA_RUNTIME_DECLINED.load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let status =
            tauri::async_runtime::spawn_blocking(move || stt::ort_accel::status(use_gpu)).await;
        if let Ok(Err(stt::ort_accel::OrtFallback::RuntimeMissing(libs))) = status {
            dev_log!(
                "[STT/ONNX] CUDA runtime missing ({}) — downloading it",
                libs.join(", ")
            );
            if let Err(e) = install_cuda_runtime_inner(&app).await {
                dev_log!("[STT/ONNX] ⚠️ CUDA runtime download stopped: {}", e);
            }
        }
    });
}

/// Download and load the CUDA runtime, then reload the engine on the GPU.
async fn install_cuda_runtime_inner(app: &AppHandle) -> Result<OnnxAccelStatus, String> {
    if model_downloader::claim_download_slot(CUDA_RUNTIME_DOWNLOAD).is_err() {
        // Already running (started automatically): its progress events tell the rest.
        let use_gpu = app
            .state::<AppState>()
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .use_gpu;
        return tauri::async_runtime::spawn_blocking(move || {
            stt::ort_accel::status(use_gpu).into()
        })
        .await
        .map_err(|e| e.to_string());
    }
    let _slot = model_downloader::DownloadSlotGuard(CUDA_RUNTIME_DOWNLOAD);
    let cancel = model_downloader::register_cancel_token(CUDA_RUNTIME_DOWNLOAD);
    let _cancel_guard = model_downloader::CancelTokenGuard(CUDA_RUNTIME_DOWNLOAD);
    CUDA_RUNTIME_DECLINED.store(false, std::sync::atomic::Ordering::Relaxed);

    let total_mb = stt::cuda_runtime::manifest()
        .map(|m| m.download_bytes() as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0);
    let progress = |downloaded_mb: f64, status: &str| model_downloader::DownloadProgress {
        model: CUDA_RUNTIME_DOWNLOAD.to_string(),
        downloaded_mb,
        total_mb,
        percent: if total_mb > 0.0 {
            (downloaded_mb / total_mb * 100.0).min(100.0)
        } else {
            0.0
        },
        status: status.to_string(),
    };
    emit_cuda_runtime_progress(app, progress(0.0, "starting"));

    let mut last_percent = -1i64;
    let outcome = stt::cuda_runtime::install(&cancel, |done, _total| {
        let p = progress(done as f64 / (1024.0 * 1024.0), "downloading");
        // One event per whole percent: chunks arrive far more often than that.
        if p.percent as i64 != last_percent {
            last_percent = p.percent as i64;
            emit_cuda_runtime_progress(app, p);
        }
    })
    .await;

    match outcome {
        Ok(stt::cuda_runtime::InstallOutcome::Installed) => {}
        Ok(stt::cuda_runtime::InstallOutcome::Cancelled) => {
            CUDA_RUNTIME_DECLINED.store(true, std::sync::atomic::Ordering::Relaxed);
            emit_cuda_runtime_progress(app, progress(0.0, "cancelled"));
            return Err(i18n::msg::download_cancelled(CUDA_RUNTIME_DOWNLOAD));
        }
        Err(e) => {
            emit_cuda_runtime_progress(app, progress(0.0, "error"));
            return Err(e);
        }
    }

    stt::ort_accel::reprobe();
    let state = app.state::<AppState>();
    let config = state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let use_gpu = config.use_gpu;
    let status = tauri::async_runtime::spawn_blocking(move || stt::ort_accel::status(use_gpu))
        .await
        .map_err(|e| e.to_string())?;
    if status.is_ok()
        && matches!(
            config.stt_backend,
            stt::EngineType::Parakeet | stt::EngineType::Canary
        )
    {
        dev_log!("[STT/ONNX] CUDA runtime ready — reloading the engine on the GPU");
        // The fast lane may hold a CPU Parakeet too; drop it so it reloads on CUDA.
        let engines = state.engines.clone();
        let _ = tokio::task::spawn_blocking(move || engines.release_fast_lane()).await;
        reload_primary_engine(&state.engines, config).await;
        state.engines.sync_fast_lane(&state.config);
    }
    emit_cuda_runtime_progress(app, progress(total_mb, "complete"));
    Ok(status.into())
}

/// Download the CUDA 12 / cuDNN 9 runtime now (the Performance card's button), then
/// reload the engine on the GPU. Progress arrives as `cuda-runtime-progress`;
/// `cancel_model_download("cuda-runtime")` stops it.
#[tauri::command]
#[specta::specta]
async fn install_cuda_runtime(app_handle: AppHandle) -> Result<OnnxAccelStatus, String> {
    install_cuda_runtime_inner(&app_handle).await
}

/// Last progress of the CUDA runtime download, if one ran in this session.
#[tauri::command]
#[specta::specta]
fn get_cuda_runtime_progress() -> Option<model_downloader::DownloadProgress> {
    CUDA_RUNTIME_PROGRESS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Reset GPU failure counter (allows retrying GPU after fixes)
#[tauri::command]
#[specta::specta]
fn reset_gpu_failure_count() -> Result<String, String> {
    stt::gpu_health::reset_gpu_failures();
    Ok("GPU failure counter reset. GPU will be tried again on next initialization.".to_string())
}

/// Get list of installed models with their metadata
#[tauri::command]
#[specta::specta]
async fn get_installed_models() -> Result<Vec<model_downloader::ModelInfo>, String> {
    model_downloader::check_installed_models()
}

/// Ask an in-flight model download to stop. Returns false if none was running.
///
/// The partial file is kept, so pressing download again resumes rather than starting
/// the gigabytes over.
#[tauri::command]
#[specta::specta]
fn cancel_model_download(model_name: String) -> bool {
    model_downloader::cancel_download(&model_name)
}

/// Download a model with progress events
#[tauri::command]
#[specta::specta]
async fn download_model(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    model_name: String,
) -> Result<(), String> {
    // Download the model
    model_downloader::download_model(app_handle.clone(), model_name.clone()).await?;

    // Auto-reinitialize STT engine with the new model
    dev_log!(
        "[STT] Model download complete, reinitializing STT engine with model: {}",
        model_name
    );

    // Auto-select the download only when it belongs to the active backend. A
    // Parakeet download with Whisper as primary is the hybrid fast lane's model:
    // it must not evict the primary engine, only warm the lane up (below).
    let downloaded_backend = model_downloader::get_available_models()
        .iter()
        .find(|m| m.name == model_name)
        .map(|m| m.engine_type);
    let same_backend = {
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        downloaded_backend == Some(config.stt_backend)
    };
    if !same_backend {
        dev_log!(
            "[STT] Downloaded model {} belongs to another backend — primary engine kept",
            model_name
        );
        state.engines.sync_fast_lane(&state.config);
        return Ok(());
    }

    // Update config to use the new model and reinit
    {
        let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        config.model = model_name.clone();
        config.model_path = None; // Clear any stale model_path
    }

    // Reinitialize STT engine (release-then-load, see `EngineSlots::replace_primary`)
    let config = state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if reload_primary_engine(&state.engines, config).await {
        app_handle
            .emit(
                "status-changed",
                StatusEvent {
                    status: "idle".to_string(),
                    message: "Model ready! Press shortcut to dictate".to_string(),
                },
            )
            .ok();
    }

    Ok(())
}

/// Install system dependencies (Linux only - handles evdev permissions)
#[tauri::command]
#[specta::specta]
async fn install_system_dependencies(app_handle: AppHandle) -> Result<String, String> {
    dev_log!("[SETUP] Checking system dependencies...");

    #[cfg(target_os = "linux")]
    {
        use tauri_plugin_shell::ShellExt;

        let mut actions: Vec<String> = Vec::new();
        let mut needs_restart = false;

        // 1. Check evdev permissions
        let evdev_ok = check_evdev_permissions();
        dev_log!(
            "[SETUP] evdev permissions: {}",
            if evdev_ok { "OK" } else { "needed" }
        );
        if !evdev_ok {
            actions.push("evdev permissions".to_string());
            needs_restart = true;
        }

        // 2. Check xdotool (X11 direct typing + paste shortcut, handles AZERTY)
        let xdotool_ok = std::process::Command::new("which")
            .arg("xdotool")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        dev_log!(
            "[SETUP] xdotool: {}",
            if xdotool_ok { "OK" } else { "needed" }
        );
        if !xdotool_ok {
            actions.push("xdotool".to_string());
        }

        // 3. Check xclip (X11 clipboard with proper text/plain MIME for Remmina)
        let xclip_ok = std::process::Command::new("which")
            .arg("xclip")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        dev_log!("[SETUP] xclip: {}", if xclip_ok { "OK" } else { "needed" });
        if !xclip_ok {
            actions.push("xclip".to_string());
        }

        if actions.is_empty() {
            dev_log!("[SETUP] ✅ All dependencies ready");
            return Ok("All dependencies ready ✅".to_string());
        }

        dev_log!("[SETUP] Installing: {:?}", actions);

        // Build install script
        let mut script = String::from("#!/bin/sh\nset -e\n");

        // Install packages via apt (Debian/Ubuntu) or dnf (Fedora) or pacman (Arch)
        let packages: Vec<&str> = actions
            .iter()
            .filter(|a| *a != "evdev permissions")
            .map(|a| a.as_str())
            .collect();

        if !packages.is_empty() {
            let pkg_list = packages.join(" ");
            script.push_str(&format!(
                "if command -v apt-get >/dev/null 2>&1; then\n  apt-get install -y {pkg}\nelif command -v dnf >/dev/null 2>&1; then\n  dnf install -y {pkg}\nelif command -v pacman >/dev/null 2>&1; then\n  pacman -S --noconfirm {pkg}\nfi\n",
                pkg = pkg_list
            ));
        }

        // evdev permissions (udev rule + input group)
        if !evdev_ok {
            script.push_str("usermod -aG input \"$SUDO_USER\" 2>/dev/null || usermod -aG input \"$(logname)\" 2>/dev/null || true\n");
            script.push_str("echo 'KERNEL==\"uinput\", MODE=\"0660\", GROUP=\"input\"' > /etc/udev/rules.d/99-karaoketyper-uinput.rules\n");
            script.push_str("udevadm control --reload-rules && udevadm trigger\n");
        }

        // Write temp script and run with pkexec
        let script_path = std::env::temp_dir().join("karaoketyper-install.sh");
        std::fs::write(&script_path, &script)
            .map_err(|e| format!("Failed to write install script: {}", e))?;

        dev_log!("[SETUP] Running install script via pkexec...");

        let shell = app_handle.shell();
        match shell
            .command("pkexec")
            .args([
                "sh",
                script_path
                    .to_str()
                    .unwrap_or("/tmp/karaoketyper-install.sh"),
            ])
            .output()
            .await
        {
            Ok(output) => {
                let _ = std::fs::remove_file(&script_path);
                if output.status.success() {
                    let msg = if needs_restart {
                        format!(
                            "Installed: {}. Please restart the application.",
                            actions.join(", ")
                        )
                    } else {
                        format!("Installed: {} ✅", actions.join(", "))
                    };
                    dev_log!("[SETUP] ✅ {}", msg);
                    Ok(msg)
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    dev_log!("[SETUP] ❌ Install failed: {}", stderr);
                    Err(format!("Installation failed: {}", stderr))
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&script_path);
                Err(format!("Failed to run installer: {}", e))
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = app_handle;
        Ok("All dependencies ready ✅".to_string())
    }
}

#[tauri::command]
#[specta::specta]
fn get_autostart_enabled() -> bool {
    autostart::is_autostart_enabled()
}

#[tauri::command]
#[specta::specta]
async fn set_autostart_enabled(enabled: bool) -> Result<String, String> {
    if enabled {
        autostart::enable_autostart()?;
        Ok("Autostart enabled".to_string())
    } else {
        autostart::disable_autostart()?;
        Ok("Autostart disabled".to_string())
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Pin glibc's dynamic mmap threshold before the first large allocation, so the
    // inference libraries' per-dictation buffers go back to the OS on free instead of
    // accumulating in malloc arenas. No-op off Linux/glibc.
    memory::init_allocator();

    // Build the invoke handler with tauri-specta for type-safe TypeScript bindings
    let builder =
        tauri_specta::Builder::<tauri::Wry>::new().commands(tauri_specta::collect_commands![
            init_stt,
            start_recording,
            stop_recording,
            type_text,
            show_settings,
            show_overlay,
            hide_overlay,
            cancel_dictation,
            audio_devices::get_audio_devices,
            load_settings,
            save_settings,
            check_evdev_permissions,
            install_evdev_permissions,
            check_keyboard_permissions,
            check_uinput_available,
            install_system_dependencies,
            transcribe_audio,
            log_from_frontend,
            get_installed_models,
            download_model,
            cancel_model_download,
            get_system_info,
            gnome_extension::check_focused_window_extension,
            gnome_extension::install_focused_window_extension,
            gnome_extension::enable_focused_window_extension,
            gnome_extension::remove_focused_window_extension,
            get_autostart_enabled,
            set_autostart_enabled,
            model_downloader::list_orphaned_models,
            model_downloader::delete_orphaned_model,
            app_data::get_app_data_info,
            app_data::cleanup_app_data,
            get_gpu_info,
            get_gpu_status,
            get_onnx_accel_status,
            install_cuda_runtime,
            get_cuda_runtime_progress,
            get_runtime_status,
            get_history,
            copy_history_entry,
            delete_history_entry,
            clear_history,
            set_history_enabled,
            reset_gpu_failure_count,
            check_ollama_status,
            updater::check_for_update_cmd,
            updater::install_update_cmd,
            updater::get_install_kind_cmd
        ]);

    // Generate TypeScript bindings in development mode
    #[cfg(debug_assertions)]
    builder
        .export(
            specta_typescript::Typescript::default(),
            "../src/bindings.ts",
        )
        .expect("Failed to export TypeScript bindings");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // When another instance tries to start, show the existing settings window
            dev_log!("[SINGLE-INSTANCE] Another instance tried to start - focusing existing window");
            if let Some(window) = app.get_webview_window("settings") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState::default())
        .setup(|app| {
            // Before anything builds a label or reports an error: the backend's own
            // strings are picked from a process-wide language, and the stored
            // setting has to replace the compiled-in default first.
            i18n::set_current(app.state::<AppState>().config.lock().unwrap_or_else(|e| e.into_inner()).ui_language);

            // Create overlay window programmatically (like Handy)
            // Not in tauri.conf.json — gives full control over window properties
            create_overlay_window(app.handle());

            // Refresh/enable the GNOME terminal-detection extension off the main
            // thread: it shells out to gnome-extensions and gsettings.
            #[cfg(target_os = "linux")]
            {
                let app_handle = app.handle().clone();
                std::thread::spawn(move || gnome_extension::maintain_on_startup(&app_handle));
            }

            // Initialize STT engine at startup
            dev_log!("[STARTUP] Initializing STT engine...");
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = app_handle.state::<AppState>();
                match init_stt(app_handle.clone(), state).await {
                    Ok(_) => {
                        dev_log!("[STARTUP] ✅ STT engine initialized successfully");
                        spawn_cuda_runtime_auto_install(app_handle.clone());
                    }
                    Err(e) => {
                        dev_log!("[STARTUP] ⚠️  STT initialization skipped: {}", e);
                        dev_log!("[STARTUP] Open Settings to configure STT backend");
                    }
                }
            });

            let open_settings = MenuItem::with_id(
                app,
                "open_settings",
                i18n::msg::tray_settings(),
                true,
                None::<&str>,
            )?;
            let quit_item =
                MenuItem::with_id(app, "quit", i18n::msg::tray_quit(), true, None::<&str>)?;

            let spoken_language = {
                let state = app.state::<AppState>();
                let language = state.config.lock().unwrap_or_else(|e| e.into_inner()).language.clone();
                tray_language::build(app.handle(), &language)?
            };
            let menu = Menu::with_items(app, &[&spoken_language, &open_settings, &quit_item])?;

            // Kept so switching language in Settings relabels the tray immediately:
            // the menu is built once at startup and never rebuilt, so without these
            // handles the tray would stay in the language of the last restart.
            app.manage(TrayMenuItems {
                open_settings: open_settings.clone(),
                quit: quit_item.clone(),
            });

            let _tray = TrayIconBuilder::with_id("main")
                .icon(Image::from_bytes(include_bytes!("../icons/icon.png"))?)
                .menu(&menu)
                .show_menu_on_left_click(true)
                .tooltip("KaraokeTyper")
                .on_menu_event(|app, event| {
                    match event.id.as_ref() {
                        "open_settings" => {
                            if let Some(settings_win) = app.get_webview_window("settings") {
                                let _ = settings_win.show();
                                let _ = settings_win.set_focus();
                            }
                        }
                        "quit" => {
                            app.exit(0);
                        }
                        id => {
                            if let Some(code) = tray_language::code_from_menu_id(id) {
                                tray_language::pick(app, code);
                            }
                        }
                    }
                })
                .build(app)?;

            use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

            // Detect display server
            let display_server = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string());
            dev_log!("[SHORTCUT DEBUG] Display server: {}", display_server);

            if display_server == "wayland" {
                dev_log!("[SHORTCUT WARNING] ⚠️  Running on Wayland - global shortcuts may not work");
                dev_log!("[SHORTCUT WARNING] Modifiers (Ctrl, Alt) are often blocked by Wayland compositor");
                dev_log!("[SHORTCUT WARNING] Consider using X11 session or simple F-key shortcuts");
            }

            let shortcut = {
                let state = app.state::<AppState>();
                let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
                config.shortcut.clone()
            };

            dev_log!("[SHORTCUT DEBUG] Loading primary shortcut from config: '{}'", shortcut);
            dev_log!("[SHORTCUT DEBUG] ⚠️  Ctrl+Space handled by evdev only - Global Shortcuts disabled");

            // Only register F10 for Settings window
            let shortcuts_to_try = vec![
                "F10".to_string(), // Settings window
            ];

            let mut registered_shortcuts = Vec::new();

            for test_shortcut in shortcuts_to_try {
                let app_handle = app.handle().clone();
                let shortcut_name = test_shortcut.clone();

                match app.global_shortcut().on_shortcut(test_shortcut.as_str(), move |_app, _shortcut_event, event| {
                    if event.state == ShortcutState::Pressed {
                        dev_log!("[SHORTCUT DEBUG] F10 pressed - showing settings");
                        if let Some(settings_win) = app_handle.get_webview_window("settings") {
                            let _ = settings_win.show();
                            let _ = settings_win.set_focus();
                        }
                    }
                }) {
                    Ok(_) => {
                        dev_log!("[SHORTCUT DEBUG] ✅ Successfully registered shortcut: '{}'", shortcut_name);
                        registered_shortcuts.push(shortcut_name);
                    }
                    Err(e) => {
                        dev_log!("[SHORTCUT WARNING] ⚠️  Failed to register shortcut '{}': {}", shortcut_name, e);
                    }
                }
            }

            if registered_shortcuts.is_empty() {
                dev_log!("[SHORTCUT WARNING] ⚠️  Failed to register ANY global shortcuts!");
                if display_server == "wayland" {
                    dev_log!("[SHORTCUT INFO] On Wayland, global F-key shortcuts are often blocked by other apps.");
                    dev_log!("[SHORTCUT INFO] Don't worry - evdev handles Ctrl+Space for push-to-talk! 👍");
                } else {
                    dev_log!("[SHORTCUT INFO] No global shortcuts available, but evdev handles Ctrl+Space! 👍");
                }
            } else {
                dev_log!("[SHORTCUT DEBUG] 📋 Active shortcuts: {:?}", registered_shortcuts);
                if display_server == "wayland" && !registered_shortcuts.contains(&shortcut) {
                    dev_log!("[SHORTCUT WARNING] ⚠️  Your configured shortcut '{}' doesn't work on Wayland", shortcut);
                    dev_log!("[SHORTCUT WARNING] Using fallback: {:?}", registered_shortcuts);
                }
            }

            // Start keyboard listener for push-to-talk (cross-platform)
            // - Linux: uses evdev for best Wayland support
            // - Windows/macOS: uses rdev
            // NOTE: Delayed start to avoid Bluetooth audio interference during device enumeration
            dev_log!("[KEYBOARD] Starting push-to-talk listener (delayed)...");
            let app_handle_keyboard = app.handle().clone();
            #[cfg(debug_assertions)]
            e2e_trigger::start_if_requested(app.handle().clone());

            tauri::async_runtime::spawn(async move {
                // Delay startup to let Bluetooth audio devices stabilize
                // This prevents crackling/noise when the app launches with Bluetooth headsets
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;

                match keyboard_listener::start_keyboard_listener(app_handle_keyboard).await {
                    Ok(_) => {
                        dev_log!("[KEYBOARD] ✅ Keyboard listener active");
                    }
                    Err(e) => {
                        dev_log!("[KEYBOARD] ❌ Keyboard listener failed: {}", e);
                        dev_log!("[KEYBOARD] Push-to-talk will not work.");

                        #[cfg(target_os = "linux")]
                        {
                            dev_log!("[KEYBOARD] Add user to 'input' group:");
                            dev_log!("[KEYBOARD]   sudo usermod -aG input $USER");
                            dev_log!("[KEYBOARD]   Then log out and back in.");
                        }
                    }
                }
            });

            // NOTE: STT engine is initialized in the spawn block at lines 1887-1900
            // (single initialization point using init_stt function)

            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                let label = window.label();
                dev_log!("[WINDOW] Close requested for window: {}", label);

                // Hide window instead of closing (tray app behavior)
                if let Err(e) = window.hide() {
                    dev_log!("[WINDOW] Failed to hide window {}: {}", label, e);
                } else {
                    dev_log!("[WINDOW] Window {} hidden successfully", label);
                }
                api.prevent_close();
            }
            WindowEvent::Destroyed => {
                dev_log!("[WINDOW] Window {} destroyed", window.label());
            }
            _ => {}
        })
        .invoke_handler(builder.invoke_handler())
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, event| {
            // `code: None` means the last window was destroyed, `Some` an explicit
            // `app.exit()`; the log says which when the app disappears without a panic.
            if let tauri::RunEvent::ExitRequested { code, .. } = &event {
                dev_log!("[APP] Exit requested (code={:?})", code);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whisper_gets_a_long_silent_tail() {
        assert_eq!(end_padding_for(stt::EngineType::Whisper), 16_000);
        assert_eq!(end_padding_for(stt::EngineType::Canary), 3_200);
        assert_eq!(end_padding_for(stt::EngineType::Parakeet), 3_200);
    }

    #[test]
    fn transcription_timeout_scales_with_the_audio_and_is_finite() {
        use std::time::Duration;
        assert_eq!(transcription_timeout(0.0), Duration::from_secs(60));
        assert_eq!(transcription_timeout(30.0), Duration::from_secs(180));
        assert_eq!(transcription_timeout(f32::NAN), Duration::from_secs(60));
        assert!(transcription_timeout(f32::INFINITY) <= Duration::from_secs(60 + 4 * 3_600));
    }

    #[tokio::test]
    async fn a_stuck_step_times_out_into_an_error() {
        let r: Result<(), String> = with_deadline(
            "Transcription",
            std::time::Duration::from_millis(20),
            std::future::pending(),
        )
        .await;
        assert_eq!(r, Err("Transcription timed out after 0s".to_string()));
        let ok = with_deadline("x", std::time::Duration::from_secs(1), async { Ok(7) }).await;
        assert_eq!(ok, Ok(7));
    }

    #[test]
    fn recording_status_message_matches_the_activation_mode() {
        // Each mode gets its own wording, and only push-to-talk mentions releasing.
        let hold = recording_status_message(ShortcutActivation::Hold);
        let toggle = recording_status_message(ShortcutActivation::Toggle);
        let hold_or_toggle = recording_status_message(ShortcutActivation::HoldOrToggle);

        assert!(hold.contains("release") && !hold.contains("press again"));
        assert!(toggle.contains("press again") && !toggle.contains("release"));
        assert!(hold_or_toggle.contains("release") && hold_or_toggle.contains("press again"));
        assert!(
            [hold, toggle, hold_or_toggle]
                .iter()
                .all(|m| m.starts_with("Recording...")),
            "every mode keeps the shared prefix the overlay expects"
        );
    }
}
