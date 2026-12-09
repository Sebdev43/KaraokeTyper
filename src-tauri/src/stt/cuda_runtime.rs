//! CUDA 12 / cuDNN 9 runtime for ONNX Runtime's CUDA provider, fetched by the app.
//!
//! `onnxruntime_providers_cuda` (ONNX Runtime 1.24.2, CUDA 12 build) links against
//! cudart, cuBLAS/cuBLASLt, cuFFT, cuRAND and cuDNN. An NVIDIA driver alone does not
//! provide them, so on a machine without the CUDA toolkit the provider fails to load
//! and Parakeet/Canary fall back to the CPU. Rather than asking the user to install
//! the toolkit, the app downloads NVIDIA's own redistributable wheels from PyPI (the
//! set `onnxruntime-gpu[cuda,cudnn]` depends on, plus nvJitLink which cuFFT needs),
//! checks each against a pinned SHA-256, keeps only the shared libraries, and loads
//! them before the provider is registered.
//!
//! Loading: on Linux `LD_LIBRARY_PATH` is read once at process start, so the
//! libraries are `dlopen`ed with `RTLD_GLOBAL` in dependency order; the provider's
//! own `NEEDED` entries then resolve to the copies already in the process (the
//! loader matches them by soname). On Windows the directory is added to the DLL
//! search path and every DLL is loaded by full path, which has the same effect.
//!
//! System libraries win: nothing is downloaded when the provider loads, or when the
//! libraries it needs are already loadable.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One NVIDIA wheel on PyPI and the files the app keeps from it.
#[derive(Debug, Clone, Copy)]
pub struct Wheel {
    pub package: &'static str,
    pub version: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    /// Paths inside the wheel (zip) of the libraries to extract.
    pub members: &'static [&'static str],
}

/// Everything one platform needs.
#[derive(Debug, Clone, Copy)]
pub struct Manifest {
    /// Directory name of the installed set; changes whenever a version does, so an
    /// update never mixes old and new libraries.
    pub id: &'static str,
    pub wheels: &'static [Wheel],
    /// Libraries `onnxruntime_providers_cuda` links against directly: if any is
    /// missing from the system, the provider cannot load.
    pub required: &'static [&'static str],
    /// Load order, each library after its own dependencies.
    pub preload_order: &'static [&'static str],
}

const MANIFEST_ID: &str = "cu12.8-cudnn9.10";

// Versions: the CUDA 12.8 family and cuDNN 9.10, both inside the ranges
// onnxruntime-gpu 1.24 declares (`~=12.0`, `~=11.0`, `~=10.0`, `~=9.0`). Hashes and
// sizes copied from https://pypi.org/pypi/<package>/<version>/json.
pub const LINUX_X64: Manifest = Manifest {
    id: MANIFEST_ID,
    wheels: &[
        Wheel {
            package: "nvidia-cuda-runtime-cu12",
            version: "12.8.90",
            url: "https://files.pythonhosted.org/packages/0d/9b/a997b638fcd068ad6e4d53b8551a7d30fe8b404d6f1804abf1df69838932/nvidia_cuda_runtime_cu12-12.8.90-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl",
            sha256: "adade8dcbd0edf427b7204d480d6066d33902cab2a4707dcfc48a2d0fd44ab90",
            size: 954_765,
            members: &["nvidia/cuda_runtime/lib/libcudart.so.12"],
        },
        Wheel {
            package: "nvidia-nvjitlink-cu12",
            version: "12.8.93",
            url: "https://files.pythonhosted.org/packages/f6/74/86a07f1d0f42998ca31312f998bd3b9a7eff7f52378f4f270c8679c77fb9/nvidia_nvjitlink_cu12-12.8.93-py3-none-manylinux2010_x86_64.manylinux_2_12_x86_64.whl",
            sha256: "81ff63371a7ebd6e6451970684f916be2eab07321b73c9d244dc2b4da7f73b88",
            size: 39_254_836,
            members: &["nvidia/nvjitlink/lib/libnvJitLink.so.12"],
        },
        Wheel {
            package: "nvidia-cublas-cu12",
            version: "12.8.4.1",
            url: "https://files.pythonhosted.org/packages/dc/61/e24b560ab2e2eaeb3c839129175fb330dfcfc29e5203196e5541a4c44682/nvidia_cublas_cu12-12.8.4.1-py3-none-manylinux_2_27_x86_64.whl",
            sha256: "8ac4e771d5a348c551b2a426eda6193c19aa630236b418086020df5ba9667142",
            size: 594_346_921,
            members: &[
                "nvidia/cublas/lib/libcublasLt.so.12",
                "nvidia/cublas/lib/libcublas.so.12",
            ],
        },
        Wheel {
            package: "nvidia-cufft-cu12",
            version: "11.3.3.83",
            url: "https://files.pythonhosted.org/packages/1f/13/ee4e00f30e676b66ae65b4f08cb5bcbb8392c03f54f2d5413ea99a5d1c80/nvidia_cufft_cu12-11.3.3.83-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl",
            sha256: "4d2dd21ec0b88cf61b62e6b43564355e5222e4a3fb394cac0db101f2dd0d4f74",
            size: 193_118_695,
            members: &["nvidia/cufft/lib/libcufft.so.11"],
        },
        Wheel {
            package: "nvidia-curand-cu12",
            version: "10.3.9.90",
            url: "https://files.pythonhosted.org/packages/fb/aa/6584b56dc84ebe9cf93226a5cde4d99080c8e90ab40f0c27bda7a0f29aa1/nvidia_curand_cu12-10.3.9.90-py3-none-manylinux_2_27_x86_64.whl",
            sha256: "b32331d4f4df5d6eefa0554c565b626c7216f87a06a4f56fab27c3b68a830ec9",
            size: 63_619_976,
            members: &["nvidia/curand/lib/libcurand.so.10"],
        },
        Wheel {
            package: "nvidia-cuda-nvrtc-cu12",
            version: "12.8.93",
            url: "https://files.pythonhosted.org/packages/05/6b/32f747947df2da6994e999492ab306a903659555dddc0fbdeb9d71f75e52/nvidia_cuda_nvrtc_cu12-12.8.93-py3-none-manylinux2010_x86_64.manylinux_2_12_x86_64.whl",
            sha256: "a7756528852ef889772a84c6cd89d41dfa74667e24cca16bb31f8f061e3e9994",
            size: 88_040_029,
            members: &[
                "nvidia/cuda_nvrtc/lib/libnvrtc.so.12",
                "nvidia/cuda_nvrtc/lib/libnvrtc-builtins.so.12.8",
            ],
        },
        Wheel {
            package: "nvidia-cudnn-cu12",
            version: "9.10.2.21",
            url: "https://files.pythonhosted.org/packages/ba/51/e123d997aa098c61d029f76663dedbfb9bc8dcf8c60cbd6adbe42f76d049/nvidia_cudnn_cu12-9.10.2.21-py3-none-manylinux_2_27_x86_64.whl",
            sha256: "949452be657fa16687d0930933f032835951ef0892b37d2d53824d1a84dc97a8",
            size: 706_758_467,
            members: &[
                "nvidia/cudnn/lib/libcudnn.so.9",
                "nvidia/cudnn/lib/libcudnn_graph.so.9",
                "nvidia/cudnn/lib/libcudnn_ops.so.9",
                "nvidia/cudnn/lib/libcudnn_cnn.so.9",
                "nvidia/cudnn/lib/libcudnn_adv.so.9",
                "nvidia/cudnn/lib/libcudnn_heuristic.so.9",
                "nvidia/cudnn/lib/libcudnn_engines_precompiled.so.9",
                "nvidia/cudnn/lib/libcudnn_engines_runtime_compiled.so.9",
            ],
        },
    ],
    required: &[
        "libcudart.so.12",
        "libcublasLt.so.12",
        "libcublas.so.12",
        "libcufft.so.11",
        "libcurand.so.10",
        "libcudnn.so.9",
    ],
    preload_order: &[
        "libcudart.so.12",
        "libnvJitLink.so.12",
        "libcublasLt.so.12",
        "libcublas.so.12",
        "libcufft.so.11",
        "libcurand.so.10",
        "libnvrtc.so.12",
        "libcudnn_graph.so.9",
        "libcudnn_ops.so.9",
        "libcudnn_heuristic.so.9",
        "libcudnn_engines_runtime_compiled.so.9",
        "libcudnn_engines_precompiled.so.9",
        "libcudnn_cnn.so.9",
        "libcudnn_adv.so.9",
        "libcudnn.so.9",
    ],
};

pub const WINDOWS_X64: Manifest = Manifest {
    id: MANIFEST_ID,
    wheels: &[
        Wheel {
            package: "nvidia-cuda-runtime-cu12",
            version: "12.8.90",
            url: "https://files.pythonhosted.org/packages/30/a5/a515b7600ad361ea14bfa13fb4d6687abf500adc270f19e89849c0590492/nvidia_cuda_runtime_cu12-12.8.90-py3-none-win_amd64.whl",
            sha256: "c0c6027f01505bfed6c3b21ec546f69c687689aad5f1a377554bc6ca4aa993a8",
            size: 944_318,
            members: &["nvidia/cuda_runtime/bin/cudart64_12.dll"],
        },
        Wheel {
            package: "nvidia-nvjitlink-cu12",
            version: "12.8.93",
            url: "https://files.pythonhosted.org/packages/ed/d7/34f02dad2e30c31b10a51f6b04e025e5dd60e5f936af9045a9b858a05383/nvidia_nvjitlink_cu12-12.8.93-py3-none-win_amd64.whl",
            sha256: "bd93fbeeee850917903583587f4fc3a4eafa022e34572251368238ab5e6bd67f",
            size: 268_553_710,
            members: &["nvidia/nvjitlink/bin/nvJitLink_120_0.dll"],
        },
        Wheel {
            package: "nvidia-cublas-cu12",
            version: "12.8.4.1",
            url: "https://files.pythonhosted.org/packages/70/61/7d7b3c70186fb651d0fbd35b01dbfc8e755f69fd58f817f3d0f642df20c3/nvidia_cublas_cu12-12.8.4.1-py3-none-win_amd64.whl",
            sha256: "47e9b82132fa8d2b4944e708049229601448aaad7e6f296f630f2d1a32de35af",
            size: 567_544_208,
            members: &[
                "nvidia/cublas/bin/cublasLt64_12.dll",
                "nvidia/cublas/bin/cublas64_12.dll",
            ],
        },
        Wheel {
            package: "nvidia-cufft-cu12",
            version: "11.3.3.83",
            url: "https://files.pythonhosted.org/packages/7d/ec/ce1629f1e478bb5ccd208986b5f9e0316a78538dd6ab1d0484f012f8e2a1/nvidia_cufft_cu12-11.3.3.83-py3-none-win_amd64.whl",
            sha256: "7a64a98ef2a7c47f905aaf8931b69a3a43f27c55530c698bb2ed7c75c0b42cb7",
            size: 192_216_559,
            members: &["nvidia/cufft/bin/cufft64_11.dll"],
        },
        Wheel {
            package: "nvidia-curand-cu12",
            version: "10.3.9.90",
            url: "https://files.pythonhosted.org/packages/b9/75/70c05b2f3ed5be3bb30b7102b6eb78e100da4bbf6944fd6725c012831cab/nvidia_curand_cu12-10.3.9.90-py3-none-win_amd64.whl",
            sha256: "f149a8ca457277da854f89cf282d6ef43176861926c7ac85b2a0fbd237c587ec",
            size: 62_765_309,
            members: &["nvidia/curand/bin/curand64_10.dll"],
        },
        Wheel {
            package: "nvidia-cuda-nvrtc-cu12",
            version: "12.8.93",
            url: "https://files.pythonhosted.org/packages/45/51/52a3d84baa2136cc8df15500ad731d74d3a1114d4c123e043cb608d4a32b/nvidia_cuda_nvrtc_cu12-12.8.93-py3-none-win_amd64.whl",
            sha256: "7a4b6b2904850fe78e0bd179c4b655c404d4bb799ef03ddc60804247099ae909",
            size: 73_586_838,
            members: &[
                "nvidia/cuda_nvrtc/bin/nvrtc64_120_0.dll",
                "nvidia/cuda_nvrtc/bin/nvrtc-builtins64_128.dll",
            ],
        },
        Wheel {
            package: "nvidia-cudnn-cu12",
            version: "9.10.2.21",
            url: "https://files.pythonhosted.org/packages/3d/90/0bd6e586701b3a890fd38aa71c387dab4883d619d6e5ad912ccbd05bfd67/nvidia_cudnn_cu12-9.10.2.21-py3-none-win_amd64.whl",
            sha256: "c6288de7d63e6cf62988f0923f96dc339cea362decb1bf5b3141883392a7d65e",
            size: 692_992_268,
            members: &[
                "nvidia/cudnn/bin/cudnn64_9.dll",
                "nvidia/cudnn/bin/cudnn_graph64_9.dll",
                "nvidia/cudnn/bin/cudnn_ops64_9.dll",
                "nvidia/cudnn/bin/cudnn_cnn64_9.dll",
                "nvidia/cudnn/bin/cudnn_adv64_9.dll",
                "nvidia/cudnn/bin/cudnn_heuristic64_9.dll",
                "nvidia/cudnn/bin/cudnn_engines_precompiled64_9.dll",
                "nvidia/cudnn/bin/cudnn_engines_runtime_compiled64_9.dll",
            ],
        },
    ],
    required: &[
        "cudart64_12.dll",
        "cublasLt64_12.dll",
        "cublas64_12.dll",
        "cufft64_11.dll",
        "curand64_10.dll",
        "cudnn64_9.dll",
    ],
    preload_order: &[
        "cudart64_12.dll",
        "nvJitLink_120_0.dll",
        "cublasLt64_12.dll",
        "cublas64_12.dll",
        "cufft64_11.dll",
        "curand64_10.dll",
        "nvrtc-builtins64_128.dll",
        "nvrtc64_120_0.dll",
        "cudnn_graph64_9.dll",
        "cudnn_ops64_9.dll",
        "cudnn_heuristic64_9.dll",
        "cudnn_engines_runtime_compiled64_9.dll",
        "cudnn_engines_precompiled64_9.dll",
        "cudnn_cnn64_9.dll",
        "cudnn_adv64_9.dll",
        "cudnn64_9.dll",
    ],
};

/// The manifest for this build, if it has a CUDA provider at all.
pub fn manifest() -> Option<&'static Manifest> {
    if !super::ort_accel::CUDA_BUILD {
        None
    } else if cfg!(windows) {
        Some(&WINDOWS_X64)
    } else {
        Some(&LINUX_X64)
    }
}

impl Manifest {
    /// Total download, in bytes.
    pub fn download_bytes(&self) -> u64 {
        self.wheels.iter().map(|w| w.size).sum()
    }

    /// Total download, rounded up to whole MB, for the UI.
    pub fn download_mb(&self) -> u32 {
        u32::try_from(self.download_bytes().div_ceil(1024 * 1024)).unwrap_or(u32::MAX)
    }

    /// Every file the installed set must contain.
    fn files(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.wheels
            .iter()
            .flat_map(|w| w.members.iter().map(|m| file_name(m)))
    }
}

/// Last path component of a zip member (`nvidia/cublas/lib/libcublas.so.12`).
fn file_name(member: &str) -> &str {
    member.rsplit('/').next().unwrap_or(member)
}

/// The libraries of `required` that cannot be loaded. Pure: `loadable` does the
/// probing, so the choice can be tested without a GPU.
pub fn missing<'a>(required: &[&'a str], loadable: impl Fn(&str) -> bool) -> Vec<&'a str> {
    required.iter().copied().filter(|l| !loadable(l)).collect()
}

/// Root of the downloaded runtimes, beside the models.
fn root_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("karaoketyper")
        .join("cuda-runtime")
}

/// Directory of the installed set (present only once complete).
pub fn install_dir(manifest: &Manifest) -> PathBuf {
    root_dir().join(manifest.id)
}

/// Whether `dir` holds every file of `manifest`.
fn is_complete(manifest: &Manifest, dir: &Path) -> bool {
    manifest.files().all(|f| dir.join(f).is_file())
}

/// Libraries the provider needs that the system cannot load.
pub fn missing_on_system() -> Vec<String> {
    manifest()
        .map(|m| missing(m.required, loader::loadable))
        .unwrap_or_default()
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// Directory whose libraries are already loaded into the process.
static PRELOADED: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Load the downloaded runtime into the process, once. `Ok(false)` when there is
/// nothing installed. Libraries are never unloaded: the provider keeps using them.
pub fn preload_installed() -> Result<bool, String> {
    let Some(manifest) = manifest() else {
        return Ok(false);
    };
    let dir = install_dir(manifest);
    if !is_complete(manifest, &dir) {
        return Ok(false);
    }
    let mut done = PRELOADED.lock().unwrap_or_else(|e| e.into_inner());
    if done.as_deref() == Some(dir.as_path()) {
        return Ok(true);
    }
    preload(manifest.preload_order, &dir)?;
    crate::dev_log!("[STT/ONNX] CUDA runtime loaded from {}", dir.display());
    *done = Some(dir);
    Ok(true)
}

/// Load every library of `order` from `dir`, in order.
pub fn preload(order: &[&str], dir: &Path) -> Result<(), String> {
    for name in order {
        loader::load_global(&dir.join(name))?;
    }
    Ok(())
}

#[cfg(unix)]
mod loader {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn last_error() -> String {
        // SAFETY: dlerror returns null or a NUL-terminated string owned by libc,
        // valid until the next dl* call on this thread; it is copied at once.
        let e = unsafe { libc::dlerror() };
        if e.is_null() {
            "unknown dlopen error".to_string()
        } else {
            // SAFETY: non-null, NUL-terminated (see above).
            unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned()
        }
    }

    /// `dlopen(RTLD_NOW | RTLD_GLOBAL)`, leaked on purpose.
    pub fn load_global(path: &Path) -> Result<(), String> {
        let c = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: valid NUL-terminated path; running the library's initialisers is
        // the point. The handle is never closed.
        let handle = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
        if handle.is_null() {
            return Err(last_error());
        }
        Ok(())
    }

    /// Whether the dynamic loader finds `soname` on the default search path.
    pub fn loadable(soname: &str) -> bool {
        let Ok(c) = CString::new(soname) else {
            return false;
        };
        // SAFETY: valid NUL-terminated name. RTLD_LAZY keeps it cheap; the handle is
        // closed right away (the library stays if something else holds it).
        unsafe {
            let handle = libc::dlopen(c.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if handle.is_null() {
                libc::dlerror();
                false
            } else {
                libc::dlclose(handle);
                true
            }
        }
    }
}

#[cfg(windows)]
mod loader {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    /// Resolve the DLL's own imports from its directory first, then the system's.
    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// `LoadLibraryExW` by full path, leaked on purpose. Every library the runtime
    /// later asks for by bare name (cuDNN's parts, nvrtc and its builtins) is in
    /// the preload list, and Windows hands back an already loaded module for a
    /// bare name, so the process-wide search path is left alone.
    pub fn load_global(path: &Path) -> Result<(), String> {
        let w = wide(path.as_os_str());
        // SAFETY: NUL-terminated wide string; running DllMain is the point.
        let module = unsafe {
            LoadLibraryExW(
                w.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        };
        if module.is_null() {
            // SAFETY: no preconditions.
            let code = unsafe { GetLastError() };
            return Err(format!(
                "LoadLibrary {} failed: error {code}",
                path.display()
            ));
        }
        Ok(())
    }

    /// Whether the standard DLL search finds `name`.
    pub fn loadable(name: &str) -> bool {
        let w = wide(std::ffi::OsStr::new(name));
        // SAFETY: NUL-terminated wide string; the module is freed at once.
        unsafe {
            let module = LoadLibraryW(w.as_ptr());
            if module.is_null() {
                false
            } else {
                FreeLibrary(module);
                true
            }
        }
    }
}

/// Extract `members` of the zip at `wheel` into `dest`, flat, each file written to a
/// temporary name then renamed, so a crash never leaves a truncated library under
/// its real name. The zip's CRC-32 is checked as each member is read through.
pub fn extract_members(wheel: &Path, members: &[&str], dest: &Path) -> Result<(), String> {
    let file = std::fs::File::open(wheel).map_err(|e| format!("{}: {e}", wheel.display()))?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file))
        .map_err(|e| format!("{}: {e}", wheel.display()))?;
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for member in members {
        let mut entry = archive
            .by_name(member)
            .map_err(|e| format!("{member} not found in {}: {e}", wheel.display()))?;
        let target = dest.join(file_name(member));
        let tmp = dest.join(format!("{}.part", file_name(member)));
        let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out).map_err(|e| format!("{member}: {e}"))?;
        out.sync_all().map_err(|e| e.to_string())?;
        drop(out);
        std::fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Download, verify and unpack the runtime into its install directory.
///
/// Wheels go to `<root>/downloads` (a cancelled one resumes), are unpacked into
/// `<id>.partial`, and deleted once unpacked; the staging directory is renamed to
/// its final name only when every file is there, so a half-finished install is
/// never picked up. `on_progress(done, total)` covers the whole set.
pub async fn install(
    cancel: &tokio_util::sync::CancellationToken,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<InstallOutcome, String> {
    let manifest = manifest().ok_or("no CUDA build for this platform")?;
    let final_dir = install_dir(manifest);
    if is_complete(manifest, &final_dir) {
        return Ok(InstallOutcome::Installed);
    }
    let root = root_dir();
    let staging = root.join(format!("{}.partial", manifest.id));
    let downloads = root.join("downloads");
    tokio::fs::create_dir_all(&downloads)
        .await
        .map_err(|e| format!("{}: {e}", downloads.display()))?;
    tokio::fs::create_dir_all(&staging)
        .await
        .map_err(|e| format!("{}: {e}", staging.display()))?;

    let client = crate::model_downloader::build_download_client()?;
    let total = manifest.download_bytes();
    let mut done_before = 0u64;
    for wheel in manifest.wheels {
        if wheel
            .members
            .iter()
            .all(|m| staging.join(file_name(m)).is_file())
        {
            done_before += wheel.size;
            on_progress(done_before, total);
            continue;
        }
        let path = downloads.join(file_name(wheel.url));
        let outcome = crate::model_downloader::download_with_retries(
            &client,
            wheel.package,
            wheel.url,
            &path,
            wheel.size,
            wheel.sha256,
            cancel,
            |d, _| on_progress(done_before + d, total),
        )
        .await?;
        if outcome == crate::model_downloader::DownloadOutcome::Cancelled {
            return Ok(InstallOutcome::Cancelled);
        }
        let (wheel_path, staging_dir, members) = (path.clone(), staging.clone(), wheel.members);
        tokio::task::spawn_blocking(move || extract_members(&wheel_path, members, &staging_dir))
            .await
            .map_err(|e| e.to_string())??;
        let _ = tokio::fs::remove_file(&path).await;
        done_before += wheel.size;
        on_progress(done_before, total);
    }

    if !is_complete(manifest, &staging) {
        return Err("CUDA runtime incomplete after extraction".to_string());
    }
    // A final directory that lost a file (deleted by hand) would block the rename.
    let _ = tokio::fs::remove_dir_all(&final_dir).await;
    tokio::fs::rename(&staging, &final_dir)
        .await
        .map_err(|e| format!("{}: {e}", final_dir.display()))?;
    let _ = tokio::fs::remove_dir(&downloads).await;
    Ok(InstallOutcome::Installed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn each_manifest() -> [&'static Manifest; 2] {
        [&LINUX_X64, &WINDOWS_X64]
    }

    #[test]
    fn manifests_pin_every_wheel() {
        for m in each_manifest() {
            for w in m.wheels {
                assert_eq!(w.sha256.len(), 64, "{}", w.package);
                assert!(w
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
                assert!(w
                    .url
                    .starts_with("https://files.pythonhosted.org/packages/"));
                let wheel_name = file_name(w.url);
                assert!(
                    wheel_name.starts_with(&format!(
                        "{}-{}-",
                        w.package.replace('-', "_"),
                        w.version
                    )),
                    "{wheel_name} does not match {} {}",
                    w.package,
                    w.version
                );
                assert!(w.size > 0 && !w.members.is_empty());
            }
        }
        assert!(LINUX_X64.wheels.iter().all(|w| w.url.contains("manylinux")));
        assert!(WINDOWS_X64
            .wheels
            .iter()
            .all(|w| w.url.ends_with("win_amd64.whl")));
    }

    #[test]
    fn every_required_and_preloaded_library_comes_from_a_wheel() {
        for m in each_manifest() {
            let files: Vec<&str> = m.files().collect();
            for lib in m.required.iter().chain(m.preload_order) {
                assert!(files.contains(lib), "{lib} is not extracted from any wheel");
            }
            for lib in m.required {
                assert!(m.preload_order.contains(lib), "{lib} is never preloaded");
            }
        }
    }

    /// The order the loader needs, from the libraries' own NEEDED entries
    /// (objdump -p on the wheels): cuBLAS needs cuBLASLt, cuFFT needs nvJitLink,
    /// every cuDNN part needs cudnn_graph, cnn/adv need ops.
    #[test]
    fn dependencies_load_before_their_dependents() {
        let before = |order: &[&str], a: &str, b: &str| {
            let pos = |x: &str| order.iter().position(|l| *l == x).unwrap();
            assert!(pos(a) < pos(b), "{a} must load before {b}");
        };
        let l = LINUX_X64.preload_order;
        before(l, "libcublasLt.so.12", "libcublas.so.12");
        before(l, "libnvJitLink.so.12", "libcufft.so.11");
        for part in ["ops", "cnn", "adv", "heuristic", "engines_precompiled"] {
            before(l, "libcudnn_graph.so.9", &format!("libcudnn_{part}.so.9"));
        }
        before(l, "libcudnn_ops.so.9", "libcudnn_cnn.so.9");
        before(l, "libcudnn_ops.so.9", "libcudnn_adv.so.9");
        let w = WINDOWS_X64.preload_order;
        before(w, "cublasLt64_12.dll", "cublas64_12.dll");
        before(w, "nvJitLink_120_0.dll", "cufft64_11.dll");
        before(w, "cudnn_graph64_9.dll", "cudnn_ops64_9.dll");
        before(w, "cudnn_ops64_9.dll", "cudnn_adv64_9.dll");
    }

    #[test]
    fn missing_lists_only_what_the_loader_cannot_find() {
        let req = LINUX_X64.required;
        assert!(missing(req, |_| true).is_empty());
        assert_eq!(missing(req, |_| false), req.to_vec());
        // The reported machine: driver present, no toolkit, no cuDNN.
        let system = ["libcudart.so.12"];
        assert_eq!(
            missing(req, |l| system.contains(&l)),
            vec![
                "libcublasLt.so.12",
                "libcublas.so.12",
                "libcufft.so.11",
                "libcurand.so.10",
                "libcudnn.so.9"
            ]
        );
    }

    #[test]
    fn download_size_is_shown_in_whole_megabytes() {
        let m = &LINUX_X64;
        assert_eq!(
            m.download_bytes(),
            m.wheels.iter().map(|w| w.size).sum::<u64>()
        );
        // About 1.6 GB on Linux, 1.8 GB on Windows (bigger nvJitLink wheel).
        assert!((1500..1800).contains(&LINUX_X64.download_mb()));
        assert!((1700..2000).contains(&WINDOWS_X64.download_mb()));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kt-cuda-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn extraction_keeps_only_the_listed_members_flat() {
        let dir = scratch("extract");
        let wheel = dir.join("w.whl");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&wheel).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("nvidia/x/lib/liba.so.1", b"AAA".as_slice()),
            ("nvidia/x/lib/libb.so.1", b"BB"),
            ("nvidia/x/__init__.py", b""),
        ] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();

        let out = dir.join("out");
        extract_members(&wheel, &["nvidia/x/lib/liba.so.1"], &out).unwrap();
        assert_eq!(std::fs::read(out.join("liba.so.1")).unwrap(), b"AAA");
        let names: Vec<_> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("liba.so.1")]);

        let err = extract_members(&wheel, &["nvidia/x/lib/libc.so.1"], &out).unwrap_err();
        assert!(err.contains("libc.so.1"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completeness_needs_every_file() {
        let dir = scratch("complete");
        let m = &LINUX_X64;
        let files: Vec<&str> = m.files().collect();
        for f in &files[..files.len() - 1] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        assert!(!is_complete(m, &dir));
        std::fs::write(dir.join(files[files.len() - 1]), b"").unwrap();
        assert!(is_complete(m, &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real thing: downloads the Linux wheels (~1.6 GB), verifies, unpacks and
    /// dlopens them in order. No GPU needed. `KT_CUDA_TEST_DIR=<dir> cargo test --
    /// --ignored real_runtime`.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[tokio::test]
    #[ignore = "downloads ~1.6 GB from PyPI"]
    async fn real_runtime_downloads_and_loads() {
        let dir = PathBuf::from(std::env::var("KT_CUDA_TEST_DIR").expect("KT_CUDA_TEST_DIR"));
        let downloads = dir.join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let client = crate::model_downloader::build_download_client().unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        let out = dir.join("lib");
        for w in LINUX_X64.wheels {
            let path = downloads.join(file_name(w.url));
            let outcome = crate::model_downloader::download_with_retries(
                &client,
                w.package,
                w.url,
                &path,
                w.size,
                w.sha256,
                &cancel,
                |_, _| {},
            )
            .await
            .unwrap();
            assert_eq!(outcome, crate::model_downloader::DownloadOutcome::Completed);
            extract_members(&path, w.members, &out).unwrap();
        }
        assert!(is_complete(&LINUX_X64, &out));
        preload(LINUX_X64.preload_order, &out).unwrap();
        // Now loaded: the provider's NEEDED entries resolve by soname.
        assert!(missing(LINUX_X64.required, loader::loadable).is_empty());
        eprintln!(
            "loaded {} libraries from {}",
            LINUX_X64.preload_order.len(),
            out.display()
        );
    }
}
