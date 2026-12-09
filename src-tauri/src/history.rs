//! Local transcription history: the last dictations, kept on this machine only,
//! so a text whose paste failed can still be copied back from Settings.
//!
//! One small JSON file in the app data directory, rewritten whole on each change
//! (at most `MAX_ENTRIES` short texts). Turning the history off also erases it.

use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// How many dictations are kept; the oldest goes first.
pub const MAX_ENTRIES: usize = 50;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct HistoryEntry {
    pub id: u32,
    /// Unix time in milliseconds (a float so it reaches TypeScript as a number).
    pub created_at_ms: f64,
    pub text: String,
}

/// What Settings shows: the switch and the entries, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct HistoryView {
    pub enabled: bool,
    pub entries: Vec<HistoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct HistoryFile {
    #[serde(default = "default_enabled")]
    enabled: bool,
    #[serde(default)]
    next_id: u32,
    #[serde(default)]
    entries: Vec<HistoryEntry>,
}

fn default_enabled() -> bool {
    true
}

impl Default for HistoryFile {
    fn default() -> Self {
        Self {
            enabled: true,
            next_id: 0,
            entries: Vec::new(),
        }
    }
}

pub struct HistoryStore {
    path: PathBuf,
    data: Mutex<HistoryFile>,
}

/// `<data dir>/karaoketyper/history.json`, next to the app's other data.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("karaoketyper").join("history.json"))
}

impl HistoryStore {
    /// Load the store at `path`. A missing file starts empty and enabled (first
    /// run). A file that exists but cannot be read starts empty and **disabled**:
    /// it may hold the user's "off", which must not silently turn back on, and
    /// nothing is written over it until the user flips the switch again.
    #[must_use]
    pub fn load(path: PathBuf) -> Self {
        let data = match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HistoryFile::default(),
            read => read
                .ok()
                .and_then(|raw| serde_json::from_str::<HistoryFile>(&raw).ok())
                .map(|mut file| {
                    file.entries.truncate(MAX_ENTRIES);
                    file
                })
                .unwrap_or_else(|| {
                    crate::dev_log!("[HISTORY] {} unreadable — history off", path.display());
                    HistoryFile {
                        enabled: false,
                        ..HistoryFile::default()
                    }
                }),
        };
        Self {
            path,
            data: Mutex::new(data),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HistoryFile> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[must_use]
    pub fn view(&self) -> HistoryView {
        let data = self.lock();
        HistoryView {
            enabled: data.enabled,
            entries: data.entries.clone(),
        }
    }

    /// Record a dictation. `false` when nothing was kept (history off, or blank).
    pub fn add(&self, text: &str, created_at_ms: f64) -> Result<bool, String> {
        let text = text.trim();
        let mut data = self.lock();
        if !data.enabled || text.is_empty() {
            return Ok(false);
        }
        let id = data.next_id;
        data.next_id = data.next_id.wrapping_add(1);
        data.entries.insert(
            0,
            HistoryEntry {
                id,
                created_at_ms,
                text: text.to_string(),
            },
        );
        data.entries.truncate(MAX_ENTRIES);
        write_file(&self.path, &data)?;
        Ok(true)
    }

    #[must_use]
    pub fn text(&self, id: u32) -> Option<String> {
        self.lock()
            .entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.text.clone())
    }

    pub fn delete(&self, id: u32) -> Result<(), String> {
        let mut data = self.lock();
        data.entries.retain(|e| e.id != id);
        write_file(&self.path, &data)
    }

    pub fn clear(&self) -> Result<(), String> {
        let mut data = self.lock();
        data.entries.clear();
        write_file(&self.path, &data)
    }

    /// Turning the history off erases what it holds: "off" means nothing stays.
    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        let mut data = self.lock();
        data.enabled = enabled;
        if !enabled {
            data.entries.clear();
        }
        write_file(&self.path, &data)
    }
}

/// Write through a temporary file and a rename, so a crash mid-write never
/// leaves a truncated history behind.
fn write_file(path: &Path, data: &HistoryFile) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("History: {e}"))?;
    }
    let json = serde_json::to_string(data).map_err(|e| format!("History: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    write_private(&tmp, json.as_bytes()).map_err(|e| format!("History: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("History: {e}"))
}

/// Dictated text is private: readable by the user only where the OS allows it.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh path under the system temp dir, removed when dropped.
    struct TempPath(PathBuf);

    impl TempPath {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kt-history-{}-{}-{name}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            Self(dir.join("history.json"))
        }
    }

    impl Drop for TempPath {
        fn drop(&mut self) {
            if let Some(dir) = self.0.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    #[test]
    fn entries_are_newest_first_capped_and_survive_a_reload() {
        let tmp = TempPath::new("cap");
        let store = HistoryStore::load(tmp.0.clone());
        for i in 0..(MAX_ENTRIES + 5) {
            assert!(store.add(&format!("text {i}"), i as f64).unwrap());
        }
        let view = store.view();
        assert_eq!(view.entries.len(), MAX_ENTRIES);
        assert_eq!(view.entries[0].text, format!("text {}", MAX_ENTRIES + 4));
        assert_eq!(view.entries[MAX_ENTRIES - 1].text, "text 5");

        let reloaded = HistoryStore::load(tmp.0.clone());
        assert_eq!(reloaded.view(), view);
        assert!(reloaded.add("after reload", 0.0).unwrap());
        let ids: std::collections::HashSet<u32> =
            reloaded.view().entries.iter().map(|e| e.id).collect();
        assert_eq!(ids.len(), MAX_ENTRIES, "ids stay unique across a reload");
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempPath::new("mode");
        let store = HistoryStore::load(tmp.0.clone());
        store.add("secret", 0.0).unwrap();
        let mode = std::fs::metadata(&tmp.0).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn delete_clear_and_lookup() {
        let tmp = TempPath::new("delete");
        let store = HistoryStore::load(tmp.0.clone());
        store.add("first", 1.0).unwrap();
        store.add("second", 2.0).unwrap();
        let first = store.view().entries[1].id;
        assert_eq!(store.text(first).as_deref(), Some("first"));
        store.delete(first).unwrap();
        assert_eq!(store.text(first), None);
        assert_eq!(store.view().entries.len(), 1);
        store.clear().unwrap();
        assert!(HistoryStore::load(tmp.0.clone()).view().entries.is_empty());
    }

    #[test]
    fn disabled_history_keeps_nothing_and_erases_what_it_had() {
        let tmp = TempPath::new("disabled");
        let store = HistoryStore::load(tmp.0.clone());
        store.add("kept", 1.0).unwrap();
        store.set_enabled(false).unwrap();
        assert!(store.view().entries.is_empty(), "turning off erases");
        assert!(!store.add("dropped", 2.0).unwrap());
        let reloaded = HistoryStore::load(tmp.0.clone());
        assert!(!reloaded.view().enabled, "the switch is persisted");
        assert!(reloaded.view().entries.is_empty());
    }

    #[test]
    fn blank_text_is_not_recorded() {
        let tmp = TempPath::new("blank");
        let store = HistoryStore::load(tmp.0.clone());
        assert!(store.view().enabled, "first run: on");
        assert!(!store.add("   ", 0.0).unwrap());
        assert!(store.view().entries.is_empty());
    }

    #[test]
    fn a_corrupt_file_turns_history_off_and_is_left_untouched() {
        let tmp = TempPath::new("corrupt");
        std::fs::create_dir_all(tmp.0.parent().unwrap()).unwrap();
        std::fs::write(&tmp.0, "{not json").unwrap();
        let store = HistoryStore::load(tmp.0.clone());
        assert_eq!(
            store.view(),
            HistoryView {
                enabled: false,
                entries: vec![]
            }
        );
        assert!(!store.add("dictated", 0.0).unwrap());
        assert_eq!(std::fs::read_to_string(&tmp.0).unwrap(), "{not json");
    }
}
