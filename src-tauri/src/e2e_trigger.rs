//! Debug builds only: drive the shortcut machine from a FIFO named by `KT_E2E_FIFO`
//! (`press`, `release`, `esc` per line), for end-to-end runs where no evdev device
//! exists (containers, CI). Same machine and effect executor as the real listener.

use crate::shortcut_activation::{KeyEvent, SharedMachine};
use crate::shortcut_session::{cancel_key, feed_key, spawn_effect_executor};
use std::io::BufRead;
use tauri::AppHandle;

pub(crate) fn start_if_requested(app_handle: AppHandle) {
    let Some(path) = std::env::var_os("KT_E2E_FIFO") else {
        return;
    };
    let machine = SharedMachine::default();
    let effects = spawn_effect_executor(app_handle.clone(), machine.clone());
    std::thread::spawn(move || loop {
        let Ok(file) = std::fs::File::open(&path) else {
            crate::dev_log!("[E2E] cannot open {:?}", path);
            return;
        };
        for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
            crate::dev_log!("[E2E] {}", line.trim());
            match line.trim() {
                "press" => feed_key(&app_handle, &machine, &effects, KeyEvent::Pressed),
                "release" => feed_key(&app_handle, &machine, &effects, KeyEvent::Released),
                "esc" => cancel_key(&app_handle, &machine, &effects),
                _ => {}
            }
        }
    });
}
