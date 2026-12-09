use serde::Serialize;
use specta::Type;
use tauri::{AppHandle, Manager};

#[cfg(target_os = "linux")]
const EXT_UUID: &str = "focused-window-dbus@karaoketyper";

/// Why the extension is installed but not doing its job, so the UI can say
/// what is actually wrong instead of a generic "not enabled".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GnomeExtensionReason {
    /// GNOME Shell refuses it: its version is not in `shell-version`.
    OutOfDate,
    /// `org.gnome.shell disable-user-extensions` is true.
    UserExtensionsDisabled,
    /// Enabled, but GNOME Shell on Wayland only loads new extensions at login.
    NeedsRelogin,
    /// GNOME Shell failed to load it.
    Error,
    /// Installed but switched off.
    Disabled,
}

#[derive(Clone, Serialize, Type)]
pub struct GnomeExtensionStatus {
    pub installed: bool,
    pub enabled: bool,
    pub is_gnome: bool,
    pub is_wayland: bool,
    pub path: String,
    /// Already in `enabled-extensions`: only GNOME Shell's next login is missing.
    pub needs_restart: bool,
    /// Whether the "Enable" action could change anything right now.
    pub can_enable: bool,
    pub reason: Option<GnomeExtensionReason>,
}

/// What `gnome-extensions info` says about the extension.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct ExtInfo {
    /// The `State:` value, upper-cased (`ACTIVE`, `OUT OF DATE`, ...).
    state: Option<String>,
    /// The `Enabled:` line (GNOME 46+), when present.
    enabled: Option<bool>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_ext_info(stdout: &str) -> ExtInfo {
    let mut info = ExtInfo {
        state: None,
        enabled: None,
    };
    for line in stdout.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("State:") {
            info.state = Some(v.trim().to_uppercase());
        } else if let Some(v) = line.strip_prefix("Enabled:") {
            info.enabled = Some(matches!(v.trim().to_lowercase().as_str(), "yes" | "true"));
        }
    }
    info
}

/// Running = GNOME Shell has the extension loaded and enabled.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_running(info: &ExtInfo) -> bool {
    // GNOME <= 47 says ENABLED, GNOME 48+ says ACTIVE.
    matches!(info.state.as_deref(), Some("ACTIVE") | Some("ENABLED"))
}

/// Pick the reason shown to the user when the extension is installed but not
/// running. `info` is `None` when GNOME Shell does not know the extension at
/// all (installed during this session on Wayland).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn reason_for(
    info: Option<&ExtInfo>,
    in_enabled_list: bool,
    user_extensions_disabled: bool,
) -> Option<GnomeExtensionReason> {
    if info.is_some_and(is_running) {
        return None;
    }
    if user_extensions_disabled {
        return Some(GnomeExtensionReason::UserExtensionsDisabled);
    }
    match info.and_then(|i| i.state.as_deref()) {
        Some("OUT OF DATE") => return Some(GnomeExtensionReason::OutOfDate),
        Some("ERROR") => return Some(GnomeExtensionReason::Error),
        _ => {}
    }
    let enabled = info.and_then(|i| i.enabled).unwrap_or(false) || in_enabled_list;
    if enabled {
        Some(GnomeExtensionReason::NeedsRelogin)
    } else {
        Some(GnomeExtensionReason::Disabled)
    }
}

/// Whether enabling can change anything for this reason. It cannot when the
/// extension is already enabled (waiting for login), when GNOME refuses its
/// version, or when extensions are off globally (`enable_extension` never
/// touches `disable-user-extensions`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn can_enable(reason: Option<GnomeExtensionReason>) -> bool {
    matches!(
        reason,
        Some(GnomeExtensionReason::Disabled | GnomeExtensionReason::Error)
    )
}

/// Whether the installed `metadata.json` differs from the bundled one.
/// Compared as JSON so whitespace or key order alone never triggers a
/// reinstall; unparsable text falls back to a plain comparison.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn metadata_differs(installed: &str, bundled: &str) -> bool {
    match (
        serde_json::from_str::<serde_json::Value>(installed),
        serde_json::from_str::<serde_json::Value>(bundled),
    ) {
        (Ok(a), Ok(b)) => a != b,
        _ => installed.trim() != bundled.trim(),
    }
}

/// Add `uuid` to a GVariant string list as printed by `gsettings get`
/// (`@as []`, `['a', 'b']`). `None` when it is already there.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn add_to_gsettings_list(current: &str, uuid: &str) -> Option<String> {
    let trimmed = current.trim();
    let body = trimmed
        .strip_prefix("@as")
        .unwrap_or(trimmed)
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let items: Vec<&str> = body
        .split(',')
        .map(|s| s.trim().trim_matches('\'').trim_matches('"'))
        .filter(|s| !s.is_empty())
        .collect();
    if items.contains(&uuid) {
        return None;
    }
    let quoted: Vec<String> = items
        .iter()
        .chain(std::iter::once(&uuid))
        .map(|s| format!("'{}'", s))
        .collect();
    Some(format!("[{}]", quoted.join(", ")))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn gsettings_list_contains(current: &str, uuid: &str) -> bool {
    add_to_gsettings_list(current, uuid).is_none()
}

/// Write the two-file archive that `gnome-extensions install` expects.
///
/// Split out of `install_focused_window_extension` so it can be tested: the
/// surrounding command shells out to `gnome-extensions` and needs a GNOME
/// session, while this part is pure file writing and is the only thing in the
/// project that uses the `zip` crate — a silent change in how it stores entries
/// would leave an archive GNOME rejects, with no test to catch it.
///
/// Entries are stored uncompressed: the payload is two small text files, and
/// GNOME reads the archive once at install time.
#[cfg(target_os = "linux")]
fn write_extension_zip(
    zip_path: &std::path::Path,
    extension_js: &str,
    metadata_json: &str,
) -> Result<(), String> {
    use std::io::Write;

    let zip_file =
        std::fs::File::create(zip_path).map_err(|e| format!("Failed to create zip: {}", e))?;
    let mut zip = zip::ZipWriter::new(zip_file);

    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    for (name, contents) in [
        ("extension.js", extension_js),
        ("metadata.json", metadata_json),
    ] {
        zip.start_file(name, options)
            .map_err(|e| format!("Failed to add {} to zip: {}", name, e))?;
        zip.write_all(contents.as_bytes())
            .map_err(|e| format!("Failed to write {}: {}", name, e))?;
    }

    zip.finish()
        .map_err(|e| format!("Failed to finish zip: {}", e))?;

    Ok(())
}

#[cfg(target_os = "linux")]
fn get_gnome_extension_path() -> std::path::PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("gnome-shell")
        .join("extensions")
        .join("focused-window-dbus@karaoketyper")
}

#[cfg(target_os = "linux")]
fn gnome_cmd(program: &str, args: &[&str]) -> Option<std::process::Output> {
    let (xdg_runtime, dbus_addr) = crate::get_dbus_env();
    std::process::Command::new(program)
        .args(args)
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
        .output()
        .ok()
}

#[cfg(target_os = "linux")]
fn gsettings_get(key: &str) -> String {
    gnome_cmd("gsettings", &["get", "org.gnome.shell", key])
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn user_extensions_disabled() -> bool {
    gsettings_get("disable-user-extensions") == "true"
}

/// `None` when GNOME Shell does not know the extension (or is unreachable).
#[cfg(target_os = "linux")]
fn query_ext_info() -> Option<ExtInfo> {
    gnome_cmd("gnome-extensions", &["info", EXT_UUID])
        .filter(|o| o.status.success())
        .map(|o| parse_ext_info(&String::from_utf8_lossy(&o.stdout)))
}

#[cfg(target_os = "linux")]
fn is_gnome_desktop() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|d| d.to_lowercase().contains("gnome"))
        .unwrap_or(false)
}

/// Enable through the shell (takes effect now when the shell already knows the
/// extension) and through `enabled-extensions` (takes effect at next login
/// when it does not). Never touches `disable-user-extensions`.
#[cfg(target_os = "linux")]
fn enable_extension() -> bool {
    let cli_ok =
        gnome_cmd("gnome-extensions", &["enable", EXT_UUID]).is_some_and(|o| o.status.success());

    let current = gsettings_get("enabled-extensions");
    if let Some(new_list) = add_to_gsettings_list(&current, EXT_UUID) {
        crate::dev_log!("[GNOME EXT] Setting enabled-extensions to: {}", new_list);
        let _ = gnome_cmd(
            "gsettings",
            &["set", "org.gnome.shell", "enabled-extensions", &new_list],
        );
    }
    cli_ok
}

#[cfg(target_os = "linux")]
fn current_status() -> GnomeExtensionStatus {
    let extension_path = get_gnome_extension_path();
    let installed = extension_path.join("extension.js").exists();

    let (enabled, reason) = if installed {
        let info = query_ext_info();
        let in_list = gsettings_list_contains(&gsettings_get("enabled-extensions"), EXT_UUID);
        let reason = reason_for(info.as_ref(), in_list, user_extensions_disabled());
        (reason.is_none(), reason)
    } else {
        (false, None)
    };

    GnomeExtensionStatus {
        installed,
        enabled,
        is_gnome: is_gnome_desktop(),
        is_wayland: std::env::var("XDG_SESSION_TYPE")
            .map(|s| s == "wayland")
            .unwrap_or(false),
        path: extension_path.to_string_lossy().to_string(),
        needs_restart: reason == Some(GnomeExtensionReason::NeedsRelogin),
        can_enable: can_enable(reason),
        reason,
    }
}

/// The extension files shipped with the app (bundle resources, or the source
/// tree in development).
#[cfg(target_os = "linux")]
fn bundled_source_dir(app_handle: &AppHandle) -> Result<std::path::PathBuf, String> {
    let resource_path = app_handle
        .path()
        .resource_dir()
        .map_err(|e| format!("Failed to get resource dir: {}", e))?
        .join("focused-window-dbus");
    let dev_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources")
        .join("focused-window-dbus");

    if resource_path.exists() {
        Ok(resource_path)
    } else if dev_path.exists() {
        Ok(dev_path)
    } else {
        Err(format!(
            "Extension files not found. Checked:\n  - {}\n  - {}",
            resource_path.display(),
            dev_path.display()
        ))
    }
}

/// Zip the bundled files and `gnome-extensions install --force` them.
#[cfg(target_os = "linux")]
fn install_from(source_path: &std::path::Path) -> Result<(), String> {
    use std::fs;

    let extension_js = fs::read_to_string(source_path.join("extension.js"))
        .map_err(|e| format!("Failed to read extension.js: {}", e))?;
    let metadata_json = fs::read_to_string(source_path.join("metadata.json"))
        .map_err(|e| format!("Failed to read metadata.json: {}", e))?;

    let zip_path = std::env::temp_dir().join(format!("{}.zip", EXT_UUID));
    write_extension_zip(&zip_path, &extension_js, &metadata_json)?;
    crate::dev_log!("[GNOME EXT] Created zip at: {}", zip_path.display());

    let install_result = gnome_cmd(
        "gnome-extensions",
        &["install", "--force", &zip_path.to_string_lossy()],
    );
    let _ = fs::remove_file(&zip_path);

    match install_result {
        Some(o) if o.status.success() => Ok(()),
        Some(o) => Err(format!(
            "gnome-extensions install failed: {}",
            String::from_utf8_lossy(&o.stderr)
        )),
        None => Err("Failed to run gnome-extensions install".to_string()),
    }
}

/// Startup maintenance on GNOME: install the extension when it is missing,
/// refresh an installed copy whose metadata differs from the bundled one, and
/// enable it when it is off. Silent (no prompt, no logout). Blocking; the
/// caller runs it off the main thread.
#[cfg(target_os = "linux")]
pub fn maintain_on_startup(app_handle: &AppHandle) {
    if !is_gnome_desktop() {
        return;
    }
    let source = match bundled_source_dir(app_handle) {
        Ok(s) => s,
        Err(e) => {
            crate::dev_log!("[GNOME EXT] {}", e);
            return;
        }
    };
    let installed_dir = get_gnome_extension_path();
    let installed =
        std::fs::read_to_string(installed_dir.join("metadata.json")).unwrap_or_default();
    let bundled = std::fs::read_to_string(source.join("metadata.json")).unwrap_or_default();
    let missing = !installed_dir.join("extension.js").exists();

    if missing || (!bundled.is_empty() && metadata_differs(&installed, &bundled)) {
        match install_from(&source) {
            Ok(()) => crate::dev_log!("[GNOME EXT] Installed/refreshed extension at startup"),
            Err(e) => {
                crate::dev_log!("[GNOME EXT] Startup install failed: {}", e);
                if missing {
                    return;
                }
            }
        }
    }

    if !query_ext_info().as_ref().is_some_and(is_running) {
        let ok = enable_extension();
        crate::dev_log!("[GNOME EXT] Startup enable attempted (cli ok: {})", ok);
    }
}

#[cfg(not(target_os = "linux"))]
fn not_linux_status() -> GnomeExtensionStatus {
    GnomeExtensionStatus {
        installed: false,
        enabled: false,
        is_gnome: false,
        is_wayland: false,
        path: String::new(),
        needs_restart: false,
        can_enable: false,
        reason: None,
    }
}

#[tauri::command]
#[specta::specta]
pub async fn check_focused_window_extension() -> Result<GnomeExtensionStatus, String> {
    #[cfg(target_os = "linux")]
    {
        tokio::task::spawn_blocking(current_status)
            .await
            .map_err(|e| format!("Task failed: {}", e))
    }

    #[cfg(not(target_os = "linux"))]
    {
        Ok(not_linux_status())
    }
}

/// Enable the installed extension and return the resulting status.
#[tauri::command]
#[specta::specta]
pub async fn enable_focused_window_extension() -> Result<GnomeExtensionStatus, String> {
    #[cfg(target_os = "linux")]
    {
        tokio::task::spawn_blocking(|| {
            if !get_gnome_extension_path().join("extension.js").exists() {
                return Err("Extension is not installed".to_string());
            }
            enable_extension();
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(current_status())
        })
        .await
        .map_err(|e| format!("Task failed: {}", e))?
    }

    #[cfg(not(target_os = "linux"))]
    {
        Ok(not_linux_status())
    }
}

#[tauri::command]
#[specta::specta]
pub async fn install_focused_window_extension(app_handle: AppHandle) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let source_path = bundled_source_dir(&app_handle)?;

        tokio::task::spawn_blocking(move || {
            install_from(&source_path)?;
            crate::dev_log!("[GNOME EXT] Extension installed via gnome-extensions");

            std::thread::sleep(std::time::Duration::from_millis(500));
            enable_extension();

            if query_ext_info().as_ref().is_some_and(is_running) {
                Ok(crate::i18n::msg::gnome_installed_active().to_string())
            } else {
                Ok(crate::i18n::msg::gnome_installed_relogin().to_string())
            }
        })
        .await
        .map_err(|e| format!("Task failed: {}", e))?
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = app_handle;
        Err("GNOME extensions are only available on Linux".to_string())
    }
}

#[tauri::command]
#[specta::specta]
pub async fn remove_focused_window_extension() -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        tokio::task::spawn_blocking(|| {
            use std::fs;

            let extension_path = get_gnome_extension_path();

            if !extension_path.exists() {
                return Ok("Extension was not installed".to_string());
            }

            let (xdg_runtime, dbus_addr) = crate::get_dbus_env();
            let _ = std::process::Command::new("gnome-extensions")
                .args(["disable", EXT_UUID])
                .env("XDG_RUNTIME_DIR", &xdg_runtime)
                .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
                .output();

            fs::remove_dir_all(&extension_path)
                .map_err(|e| format!("Failed to remove extension: {}", e))?;

            crate::dev_log!(
                "[GNOME EXT] Extension removed: {}",
                extension_path.display()
            );

            Ok("Extension removed!\n\nLog out and back in to complete the removal.".to_string())
        })
        .await
        .map_err(|e| format!("Task failed: {}", e))?
    }

    #[cfg(not(target_os = "linux"))]
    {
        Err("GNOME extensions are only available on Linux".to_string())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::write_extension_zip;
    use std::io::Read;

    /// The archive GNOME receives must hold both files, under exactly these
    /// names and byte for byte. Remove either `start_file` call and this fails.
    #[test]
    fn the_archive_holds_both_files_unchanged() {
        let dir = std::env::temp_dir().join(format!("karaoketyper-ziptest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let zip_path = dir.join("extension.zip");

        let js = "// accents: é à ü, and a brace }\nlet x = 1;\n";
        let meta = r#"{"uuid":"focused-window-dbus@karaoketyper","name":"Focused Window"}"#;

        write_extension_zip(&zip_path, js, meta).expect("writing the archive");

        let file = std::fs::File::open(&zip_path).expect("reopening the archive");
        let mut archive = zip::ZipArchive::new(file).expect("the archive is readable");

        // zip 9 returns each entry name as `Result<Cow<str>, ZipError>` — a
        // name that is not valid UTF-8 is an error rather than a lossy string.
        let names: Vec<String> = (0..archive.len())
            .map(|i| {
                archive
                    .by_index(i)
                    .expect("entry is readable")
                    .name()
                    .expect("entry name is valid UTF-8")
                    .to_string()
            })
            .collect();
        assert_eq!(names.len(), 2, "exactly two entries, got {:?}", names);
        assert!(names.contains(&"extension.js".to_string()), "{:?}", names);
        assert!(names.contains(&"metadata.json".to_string()), "{:?}", names);

        for (name, expected) in [("extension.js", js), ("metadata.json", meta)] {
            let mut entry = archive.by_name(name).expect(name);
            let mut got = String::new();
            entry.read_to_string(&mut got).expect("reading the entry");
            assert_eq!(got, expected, "{} came back altered", name);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A path that cannot be created has to surface as an error rather than
    /// leaving the caller to install an archive that was never written.
    #[test]
    fn an_unwritable_path_is_reported() {
        let err = write_extension_zip(
            std::path::Path::new("/proc/self/definitely-not-writable/x.zip"),
            "js",
            "{}",
        )
        .expect_err("writing under /proc must fail");
        assert!(err.contains("Failed to create zip"), "{}", err);
    }
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    const INFO_48: &str = "focused-window-dbus@karaoketyper\n  Name: Focused Window D-Bus\n  Enabled: Yes\n  State: OUT OF DATE\n";

    #[test]
    fn info_output_is_parsed() {
        let info = parse_ext_info(INFO_48);
        assert_eq!(info.state.as_deref(), Some("OUT OF DATE"));
        assert_eq!(info.enabled, Some(true));
        assert_eq!(
            parse_ext_info("  State: ENABLED\n"),
            ExtInfo {
                state: Some("ENABLED".into()),
                enabled: None
            }
        );
        assert_eq!(parse_ext_info("  Enabled: No\n").enabled, Some(false));
    }

    #[test]
    fn active_and_enabled_states_mean_running() {
        for s in ["State: ACTIVE", "State: ENABLED"] {
            let info = parse_ext_info(s);
            assert!(is_running(&info), "{}", s);
            assert_eq!(reason_for(Some(&info), false, true), None);
        }
        assert!(!is_running(&parse_ext_info("State: INACTIVE")));
    }

    #[test]
    fn reasons_are_picked_in_order() {
        let ood = parse_ext_info(INFO_48);
        assert_eq!(
            reason_for(Some(&ood), true, true),
            Some(GnomeExtensionReason::UserExtensionsDisabled)
        );
        assert_eq!(
            reason_for(Some(&ood), true, false),
            Some(GnomeExtensionReason::OutOfDate)
        );
        assert_eq!(
            reason_for(Some(&parse_ext_info("State: ERROR")), true, false),
            Some(GnomeExtensionReason::Error)
        );
        // Unknown to the shell but listed: installed this session on Wayland.
        assert_eq!(
            reason_for(None, true, false),
            Some(GnomeExtensionReason::NeedsRelogin)
        );
        assert_eq!(
            reason_for(
                Some(&parse_ext_info("Enabled: Yes\nState: INITIALIZED")),
                false,
                false
            ),
            Some(GnomeExtensionReason::NeedsRelogin)
        );
        assert_eq!(
            reason_for(
                Some(&parse_ext_info("Enabled: No\nState: INACTIVE")),
                false,
                false
            ),
            Some(GnomeExtensionReason::Disabled)
        );
    }

    #[test]
    fn enable_is_offered_only_when_it_can_change_something() {
        use GnomeExtensionReason::*;
        assert!(can_enable(Some(Disabled)));
        assert!(can_enable(Some(Error)));
        for r in [NeedsRelogin, OutOfDate, UserExtensionsDisabled] {
            assert!(!can_enable(Some(r)), "{:?}", r);
        }
        assert!(!can_enable(None));
    }

    #[test]
    fn metadata_comparison_ignores_formatting_only() {
        let a = r#"{"uuid":"x","version":1,"shell-version":["45"]}"#;
        let b = "{\n  \"version\": 1,\n  \"uuid\": \"x\",\n  \"shell-version\": [\"45\"]\n}\n";
        assert!(!metadata_differs(a, b));
        assert!(metadata_differs(
            a,
            r#"{"uuid":"x","version":2,"shell-version":["45"]}"#
        ));
        assert!(metadata_differs("", b));
        assert!(!metadata_differs("not json\n", "not json"));
    }

    #[test]
    fn the_bundled_metadata_supports_current_gnome() {
        let meta: serde_json::Value = serde_json::from_str(include_str!(
            "../resources/focused-window-dbus/metadata.json"
        ))
        .expect("valid JSON");
        let versions = meta["shell-version"].as_array().expect("list");
        for v in ["48", "49"] {
            assert!(versions.iter().any(|x| x == v), "missing {}", v);
        }
    }

    #[test]
    fn enabled_list_is_edited_without_duplicates() {
        let u = "focused-window-dbus@karaoketyper";
        assert_eq!(
            add_to_gsettings_list("@as []", u),
            Some(format!("['{}']", u))
        );
        assert_eq!(add_to_gsettings_list("", u), Some(format!("['{}']", u)));
        assert_eq!(
            add_to_gsettings_list("['a@b', 'c@d']\n", u),
            Some(format!("['a@b', 'c@d', '{}']", u))
        );
        assert_eq!(add_to_gsettings_list(&format!("['a@b', '{}']", u), u), None);
        // A uuid that only contains ours as a substring is not ours.
        assert!(add_to_gsettings_list(&format!("['x{}']", u), u).is_some());
        assert!(gsettings_list_contains(&format!("['{}']", u), u));
    }
}
