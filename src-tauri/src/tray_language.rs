//! The tray's "spoken language" submenu: the same choices as the language picker
//! in Settings, one click away. Picking one goes through `save_settings`, like a
//! save from the Settings window, so the engine reloads with it and an open
//! Settings window is told (`spoken-language-changed`).

use tauri::menu::{CheckMenuItem, IsMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, Wry};

use crate::i18n;

/// Prefix of the submenu's item ids, followed by the language code.
const ID_PREFIX: &str = "spoken-language:";

/// Codes and native names, in the order of the picker in `SettingsWindow.tsx`.
/// `auto` is labelled through `i18n` instead.
const LANGUAGES: &[(&str, &str)] = &[
    ("auto", ""),
    ("fr", "Français"),
    ("en", "English"),
    ("es", "Español"),
    ("de", "Deutsch"),
    ("it", "Italiano"),
    ("pt", "Português"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("ru", "Русский"),
    ("zh", "中文"),
    ("ja", "日本語"),
    ("ko", "한국어"),
];

/// Handles kept to re-check and relabel the submenu after it is built.
pub struct TrayLanguageMenu {
    submenu: Submenu<Wry>,
    items: Vec<(&'static str, CheckMenuItem<Wry>)>,
}

/// The language code a menu item id selects, if it is one of this submenu's.
#[must_use]
pub fn code_from_menu_id(id: &str) -> Option<&'static str> {
    let code = id.strip_prefix(ID_PREFIX)?;
    LANGUAGES.iter().map(|(c, _)| *c).find(|c| *c == code)
}

/// Whether the entry for `code` is the configured language. Compared trimmed and
/// case-insensitively, as the engines read it; an empty value means automatic.
#[must_use]
fn is_active(code: &str, configured: &str) -> bool {
    let configured = configured.trim();
    if configured.is_empty() {
        return code == "auto";
    }
    code.eq_ignore_ascii_case(configured)
}

fn label(code: &'static str, name: &'static str) -> &'static str {
    if code == "auto" {
        i18n::msg::tray_language_auto()
    } else {
        name
    }
}

/// Build the submenu with `configured` checked, and keep its handles in the app
/// state for [`sync`] and [`relabel`].
pub fn build(app: &AppHandle, configured: &str) -> tauri::Result<Submenu<Wry>> {
    let mut items = Vec::with_capacity(LANGUAGES.len());
    for (code, name) in LANGUAGES {
        let item = CheckMenuItem::with_id(
            app,
            format!("{ID_PREFIX}{code}"),
            label(code, name),
            true,
            is_active(code, configured),
            None::<&str>,
        )?;
        items.push((*code, item));
    }
    let kinds: Vec<&dyn IsMenuItem<Wry>> = items
        .iter()
        .map(|(_, item)| item as &dyn IsMenuItem<Wry>)
        .collect();
    let submenu = Submenu::with_items(app, i18n::msg::tray_language(), true, &kinds)?;
    app.manage(TrayLanguageMenu {
        submenu: submenu.clone(),
        items,
    });
    Ok(submenu)
}

/// Check the entry of `configured` and only it. Needed after every change, a
/// click included: a check item toggles itself natively, so clicking the active
/// one would otherwise leave nothing checked.
pub fn sync(app: &AppHandle, configured: &str) {
    if let Some(menu) = app.try_state::<TrayLanguageMenu>() {
        for (code, item) in &menu.items {
            let _ = item.set_checked(is_active(code, configured));
        }
    }
}

/// Relabel the submenu after the interface language changed.
pub fn relabel(app: &AppHandle) {
    if let Some(menu) = app.try_state::<TrayLanguageMenu>() {
        let _ = menu.submenu.set_text(i18n::msg::tray_language());
        if let Some((_, auto)) = menu.items.iter().find(|(code, _)| *code == "auto") {
            let _ = auto.set_text(i18n::msg::tray_language_auto());
        }
    }
}

/// Apply a pick from the tray: save it like Settings would, then tell an open
/// Settings window so a later save there does not write the old value back.
pub fn pick(app: &AppHandle, code: &'static str) {
    // Serialises picks: each reads the config only after the previous one saved
    // it, so two quick clicks never interleave their read-modify-write.
    static PICKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _picking = PICKING.lock().await;
        let state = app.state::<crate::AppState>();
        let mut config = state
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let previous = config.language.clone();
        config.language = code.to_string();
        match crate::save_settings(app.clone(), state, config).await {
            Ok(()) => {
                // `save_settings` only re-checks on a change; re-picking the active
                // entry changes nothing but still unchecked it natively.
                sync(&app, code);
                let _ = app.emit("spoken-language-changed", code);
            }
            Err(e) => {
                crate::dev_log!("[TRAY] Could not switch the spoken language: {}", e);
                sync(&app, &previous);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_round_trip_and_foreign_ids_are_ignored() {
        assert_eq!(code_from_menu_id("spoken-language:fr"), Some("fr"));
        assert_eq!(code_from_menu_id("spoken-language:auto"), Some("auto"));
        assert_eq!(code_from_menu_id("spoken-language:xx"), None);
        assert_eq!(code_from_menu_id("quit"), None);
    }

    #[test]
    fn the_configured_language_is_the_checked_one() {
        assert!(is_active("fr", "fr"));
        assert!(is_active("fr", " FR "));
        assert!(!is_active("en", "fr"));
        assert!(is_active("auto", ""), "an empty setting means automatic");
        assert!(is_active("auto", "AUTO"));
    }

    #[test]
    fn the_tray_offers_what_settings_offers() {
        let tsx = include_str!("../../src/components/SettingsWindow.tsx");
        for (code, _) in LANGUAGES {
            assert!(
                tsx.contains(&format!("<SelectItem value=\"{code}\">")),
                "'{code}' is in the tray but not in the Settings picker"
            );
        }
    }
}
