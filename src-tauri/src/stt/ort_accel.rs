//! Execution provider for the ONNX engines (Parakeet, Canary): CUDA when an
//! NVIDIA card is present, GPU acceleration is on and the CUDA provider really
//! loads; the CPU otherwise.
//!
//! The CUDA build of ONNX Runtime only exists for Linux and Windows on x86_64
//! (Cargo.toml enables `transcribe-rs/ort-cuda` for those targets alone), so
//! macOS and other targets always run on the CPU. The provider library and its
//! CUDA 12 / cuDNN 9 dependencies come from the user's machine at run time; when
//! any of them is missing the probe below fails and the engine runs on the CPU,
//! without an error shown to the user.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use transcribe_rs::{set_ort_accelerator, OrtAccelerator};

/// Whether this build carries ONNX Runtime's CUDA provider. Must match the
/// target condition on `transcribe-rs/ort-cuda` in Cargo.toml.
pub const CUDA_BUILD: bool = cfg!(all(
    any(target_os = "linux", target_os = "windows"),
    target_arch = "x86_64"
));

/// Set when the last ONNX engine load was given the CUDA provider, so the
/// settings footer reports where Parakeet/Canary actually run.
static CUDA_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Provider chosen for the next ONNX engine load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrtChoice {
    Cuda,
    Cpu,
}

/// Why the ONNX engines run on the CPU instead of CUDA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrtFallback {
    /// This platform's ONNX Runtime has no CUDA provider.
    NoCudaBuild,
    /// GPU acceleration is switched off in the settings.
    GpuOff,
    /// No NVIDIA card (or no driver) was found.
    NoNvidia,
    /// The CUDA provider failed to load (CUDA 12 / cuDNN 9 missing, ...).
    ProviderUnavailable(String),
}

impl OrtFallback {
    fn describe(&self) -> String {
        match self {
            Self::NoCudaBuild => "no CUDA build for this platform".to_string(),
            Self::GpuOff => "GPU acceleration off".to_string(),
            Self::NoNvidia => "no NVIDIA GPU detected".to_string(),
            Self::ProviderUnavailable(e) => format!("CUDA provider unavailable: {e}"),
        }
    }
}

/// Pure decision: `Ok` for CUDA, otherwise why not. `probe` is only consulted
/// when everything else allows CUDA, because probing it initialises the CUDA
/// runtime.
pub fn assess(
    cuda_build: bool,
    use_gpu: bool,
    nvidia_present: bool,
    probe: impl FnOnce() -> Result<(), String>,
) -> Result<(), OrtFallback> {
    if !cuda_build {
        Err(OrtFallback::NoCudaBuild)
    } else if !use_gpu {
        Err(OrtFallback::GpuOff)
    } else if !nvidia_present {
        Err(OrtFallback::NoNvidia)
    } else {
        probe().map_err(OrtFallback::ProviderUnavailable)
    }
}

/// Whether the ONNX engines can run on CUDA given `use_gpu`, and if not why. Both
/// probes are cached, so this is cheap after the first call; it does not touch
/// the provider the loaded engine already has.
pub fn status(use_gpu: bool) -> Result<(), OrtFallback> {
    assess(CUDA_BUILD, use_gpu, nvidia_present(), cuda_probe)
}

/// Pick the provider before loading Parakeet or Canary, and record it.
pub fn select(use_gpu: bool) -> OrtChoice {
    let outcome = status(use_gpu);
    let choice = if outcome.is_ok() {
        OrtChoice::Cuda
    } else {
        OrtChoice::Cpu
    };
    let reason = match &outcome {
        Ok(()) => "CUDA provider loaded".to_string(),
        Err(fallback) => fallback.describe(),
    };
    eprintln!("[STT/ONNX] execution provider: {choice:?} ({reason})");
    set_ort_accelerator(match choice {
        OrtChoice::Cuda => OrtAccelerator::Cuda,
        OrtChoice::Cpu => OrtAccelerator::CpuOnly,
    });
    CUDA_ACTIVE.store(choice == OrtChoice::Cuda, Ordering::Relaxed);
    choice
}

/// Whether the ONNX engine currently loaded runs on CUDA.
pub fn cuda_active() -> bool {
    CUDA_ACTIVE.load(Ordering::Relaxed)
}

/// `nvidia-smi` ships with the NVIDIA driver on Linux and Windows and lists the
/// cards it drives; it is absent or fails everywhere else. Cached: the hardware
/// does not change while the app runs.
fn nvidia_present() -> bool {
    static PRESENT: OnceLock<bool> = OnceLock::new();
    *PRESENT.get_or_init(|| {
        let mut cmd = Command::new("nvidia-smi");
        cmd.arg("-L");
        // No console window flashing up from the GUI app (CREATE_NO_WINDOW).
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
        CUDA_BUILD
            && cmd
                .output()
                .is_ok_and(|o| o.status.success() && lists_a_gpu(&o.stdout))
    })
}

fn lists_a_gpu(nvidia_smi_l: &[u8]) -> bool {
    String::from_utf8_lossy(nvidia_smi_l)
        .lines()
        .any(|l| l.trim_start().starts_with("GPU "))
}

/// Register the CUDA provider on a throwaway session builder: this loads
/// `onnxruntime_providers_cuda` and, through it, the CUDA runtime, cuBLAS and
/// cuDNN, and fails if any is missing. Cached, as a failed load does not heal
/// without restarting the app.
fn cuda_probe() -> Result<(), String> {
    static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
    PROBE.get_or_init(register_cuda).clone()
}

#[cfg(all(
    any(target_os = "linux", target_os = "windows"),
    target_arch = "x86_64"
))]
fn register_cuda() -> Result<(), String> {
    use ort::ep::ExecutionProvider;
    let mut builder = ort::session::Session::builder().map_err(|e| e.to_string())?;
    ort::ep::CUDA::default()
        .register(&mut builder)
        .map_err(|e| e.to_string())
}

#[cfg(not(all(
    any(target_os = "linux", target_os = "windows"),
    target_arch = "x86_64"
)))]
fn register_cuda() -> Result<(), String> {
    Err("no CUDA build for this platform".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuda_only_when_every_condition_holds() {
        assert_eq!(assess(true, true, true, || Ok(())), Ok(()));
        assert_eq!(
            assess(true, true, true, || Err("no cudnn".to_string())),
            Err(OrtFallback::ProviderUnavailable("no cudnn".to_string()))
        );
        assert_eq!(
            assess(true, true, false, || Ok(())),
            Err(OrtFallback::NoNvidia)
        );
        assert_eq!(
            assess(true, false, true, || Ok(())),
            Err(OrtFallback::GpuOff)
        );
        assert_eq!(
            assess(false, true, true, || Ok(())),
            Err(OrtFallback::NoCudaBuild)
        );
    }

    #[test]
    fn the_probe_is_skipped_unless_cuda_is_otherwise_allowed() {
        let probe = || panic!("probe must not run");
        assert_eq!(assess(true, false, true, probe), Err(OrtFallback::GpuOff));
        assert_eq!(assess(true, true, false, probe), Err(OrtFallback::NoNvidia));
        assert_eq!(
            assess(false, true, true, probe),
            Err(OrtFallback::NoCudaBuild)
        );
    }

    #[test]
    fn nvidia_smi_listing_is_recognised() {
        assert!(lists_a_gpu(
            b"GPU 0: NVIDIA GeForce RTX 3060 (UUID: GPU-abc)\n"
        ));
        assert!(!lists_a_gpu(b""));
        assert!(!lists_a_gpu(
            b"NVIDIA-SMI has failed because it couldn't communicate with the NVIDIA driver.\n"
        ));
    }

    /// Loads the real provider: on a machine without CUDA it must return an
    /// error, not abort. Needs the provider libraries copied next to the test
    /// binary (target/debug/deps); `cargo test -- --ignored cuda_probe`.
    #[test]
    #[ignore = "needs the CUDA provider libraries next to the test binary"]
    fn cuda_probe_reports_instead_of_aborting() {
        eprintln!("cuda probe: {:?}", cuda_probe());
    }

    #[test]
    fn cuda_build_matches_the_target() {
        let expected = (cfg!(target_os = "linux") || cfg!(target_os = "windows"))
            && cfg!(target_arch = "x86_64");
        assert_eq!(CUDA_BUILD, expected);
        if !CUDA_BUILD {
            assert!(register_cuda().is_err());
        }
    }
}
