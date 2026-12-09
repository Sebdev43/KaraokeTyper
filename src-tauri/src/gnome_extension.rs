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
/// all (installed during this session on Wayland). `files_accept_shell` is true
/// when the installed metadata already lists the running GNOME version: an
/// "OUT OF DATE" state is then the one GNOME computed at login, from the old files.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn reason_for(
    info: Option<&ExtInfo>,
    in_enabled_list: bool,
    user_extensions_disabled: bool,
    files_accept_shell: bool,
) -> Option<GnomeExtensionReason> {
    if info.is_some_and(is_running) {
        return None;
    }
    if user_extensions_disabled {
        return Some(GnomeExtensionReason::UserExtensionsDisabled);
    }
    match info.and_then(|i| i.state.as_deref()) {
        Some("OUT OF DATE") if files_accept_shell => {
            return Some(GnomeExtensionReason::NeedsRelogin)
        }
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

/// `metadata` with the running GNOME Shell major version added to `shell-version`.
/// GNOME refuses an extension that does not list its version, and the extension
/// only uses APIs stable since 45: declaring the running version keeps it loading
/// on releases newer than this build. Unchanged when the version is unknown, already
/// listed, or the text is not the expected JSON.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn with_shell_version(metadata: &str, major: Option<&str>) -> String {
    let Some(major) = major else {
        return metadata.to_string();
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(metadata) else {
        return metadata.to_string();
    };
    let Some(list) = value
        .get_mut("shell-version")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return metadata.to_string();
    };
    if list.iter().any(|v| v.as_str() == Some(major)) {
        return metadata.to_string();
    }
    list.push(serde_json::Value::String(major.to_string()));
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| metadata.to_string())
}

/// Major version out of `gnome-shell --version` ("GNOME Shell 51.0" -> "51").
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_shell_major(version_output: &str) -> Option<String> {
    let version = version_output.split_whitespace().last()?;
    let major = version.split('.').next()?;
    (!major.is_empty() && major.chars().all(|c| c.is_ascii_digit())).then(|| major.to_string())
}

#[cfg(target_os = "linux")]
fn running_shell_major() -> Option<String> {
    let output = gnome_cmd("gnome-shell", &["--version"])?;
    parse_shell_major(&String::from_utf8_lossy(&output.stdout))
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
        // `gnome-extensions info` translates its labels ("État:" in French): the
        // parsers read the C locale's "State:".
        .env("LC_ALL", "C")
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
        let files_accept_shell = std::fs::read_to_string(extension_path.join("metadata.json"))
            .ok()
            .zip(running_shell_major())
            .is_some_and(|(meta, major)| with_shell_version(&meta, Some(&major)) == meta);
        let reason = reason_for(
            info.as_ref(),
            in_list,
            user_extensions_disabled(),
            files_accept_shell,
        );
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

/// Write the bundled files into the user's extension folder, with the running
/// GNOME Shell version declared. Done directly rather than through
/// `gnome-extensions install`, whose silent failures left an outdated copy in place.
#[cfg(target_os = "linux")]
fn install_from(source_path: &std::path::Path) -> Result<(), String> {
    use std::fs;

    let extension_js = fs::read_to_string(source_path.join("extension.js"))
        .map_err(|e| format!("Failed to read extension.js: {}", e))?;
    let metadata_json = fs::read_to_string(source_path.join("metadata.json"))
        .map_err(|e| format!("Failed to read metadata.json: {}", e))?;
    let metadata_json = with_shell_version(&metadata_json, running_shell_major().as_deref());

    let target = get_gnome_extension_path();
    fs::create_dir_all(&target)
        .map_err(|e| format!("Failed to create {}: {}", target.display(), e))?;
    for (name, contents) in [
        ("extension.js", extension_js.as_str()),
        ("metadata.json", metadata_json.as_str()),
    ] {
        fs::write(target.join(name), contents)
            .map_err(|e| format!("Failed to write {}: {}", name, e))?;
    }
    Ok(())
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
    let bundled = std::fs::read_to_string(source.join("metadata.json"))
        .map(|m| with_shell_version(&m, running_shell_major().as_deref()))
        .unwrap_or_default();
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

#[cfg(test)]
mod pure_tests {
    use super::*;

    #[test]
    fn the_running_shell_version_is_declared_once() {
        let meta = r#"{"uuid":"x","shell-version":["45","50"]}"#;
        let out = with_shell_version(meta, Some("51"));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["shell-version"], serde_json::json!(["45", "50", "51"]));
        assert_eq!(v["uuid"], "x");
        assert_eq!(with_shell_version(meta, Some("50")), meta);
        assert_eq!(with_shell_version(meta, None), meta);
        assert_eq!(with_shell_version("not json", Some("51")), "not json");
        // A patched install compared with the same patched bundle: no reinstall loop.
        assert!(!metadata_differs(
            &out,
            &with_shell_version(meta, Some("51"))
        ));
    }

    #[test]
    fn the_shell_major_is_read_from_its_version_line() {
        assert_eq!(
            parse_shell_major("GNOME Shell 50.1\n").as_deref(),
            Some("50")
        );
        assert_eq!(
            parse_shell_major("GNOME Shell 48.rc").as_deref(),
            Some("48")
        );
        assert_eq!(parse_shell_major(""), None);
        assert_eq!(parse_shell_major("GNOME Shell beta"), None);
    }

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
            assert_eq!(reason_for(Some(&info), false, true, false), None);
        }
        assert!(!is_running(&parse_ext_info("State: INACTIVE")));
    }

    #[test]
    fn reasons_are_picked_in_order() {
        let ood = parse_ext_info(INFO_48);
        assert_eq!(
            reason_for(Some(&ood), true, true, false),
            Some(GnomeExtensionReason::UserExtensionsDisabled)
        );
        assert_eq!(
            reason_for(Some(&ood), true, false, false),
            Some(GnomeExtensionReason::OutOfDate)
        );
        assert_eq!(
            reason_for(Some(&parse_ext_info("State: ERROR")), true, false, false),
            Some(GnomeExtensionReason::Error)
        );
        // Unknown to the shell but listed: installed this session on Wayland.
        assert_eq!(
            reason_for(None, true, false, false),
            Some(GnomeExtensionReason::NeedsRelogin)
        );
        assert_eq!(
            reason_for(
                Some(&parse_ext_info("Enabled: Yes\nState: INITIALIZED")),
                false,
                false,
                false
            ),
            Some(GnomeExtensionReason::NeedsRelogin)
        );
        assert_eq!(
            reason_for(
                Some(&parse_ext_info("Enabled: No\nState: INACTIVE")),
                false,
                false,
                false
            ),
            Some(GnomeExtensionReason::Disabled)
        );
        // New files already accept this GNOME: only the login-time state is stale.
        assert_eq!(
            reason_for(Some(&ood), true, false, true),
            Some(GnomeExtensionReason::NeedsRelogin)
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
