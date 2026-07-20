//! Cross-thread signals from the tray icon / Ctrl-C into the main owner loop.

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

/// Set to request a clean shutdown.
pub static QUIT: AtomicBool = AtomicBool::new(false);

/// Requested sheep spawns, optionally carrying the tray activation coordinates.
static SPAWN: Mutex<Vec<Option<(i32, i32)>>> = Mutex::new(Vec::new());

pub fn request_spawn(at: Option<(i32, i32)>) {
    if let Ok(mut spawns) = SPAWN.lock() {
        spawns.push(at);
    }
}

pub fn take_spawns() -> Vec<Option<(i32, i32)>> {
    SPAWN
        .lock()
        .map(|mut spawns| spawns.drain(..).collect())
        .unwrap_or_default()
}
