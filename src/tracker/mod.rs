//! Window tracking in global compositor coordinates.
//!
//! Each compositor backend owns its blocking or async work on a background thread
//! and publishes complete snapshots to the main application loop. The main loop is
//! the only owner of the snapshot used by physics.

mod hyprland;
mod kwin;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A visible top-level window in global compositor coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: String,
    pub class: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Stacking index: higher = closer to the front. Used for occlusion trimming
    /// so a ledge hidden behind a window in front isn't walkable.
    pub z: i32,
    /// True for the compositor's active/focused window. Some compositors do not
    /// reliably update stacking order on Alt-Tab/fullscreen focus changes, but the
    /// active window is still visually in front for our occlusion purposes.
    pub active: bool,
    /// True for docks/panels (taskbar). Their reported top edge can sit a few px
    /// above the visual panel (floating-panel margin / shadow), so we nudge it.
    pub dock: bool,
}

pub type WindowSnapshot = Vec<WindowInfo>;

/// Callback used by tracker threads to send an immutable snapshot to the main
/// owner loop. An `Arc` lets D-Bus callbacks and reconnect loops share it.
pub(super) type Publisher = Arc<dyn Fn(WindowSnapshot) + Send + Sync>;

enum Compositor {
    Hyprland(String), // HYPRLAND_INSTANCE_SIGNATURE
    KWin,
    Unknown,
}

pub struct TrackerHandle {
    stop: Arc<AtomicBool>,
    stopped: std::sync::mpsc::Receiver<()>,
}

impl TrackerHandle {
    /// Request backend cleanup and wait briefly for it to finish.
    pub fn shutdown(&self, timeout: Duration) {
        self.stop.store(true, Ordering::Relaxed);
        if matches!(
            self.stopped.recv_timeout(timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            log::warn!("Window tracker did not stop within {timeout:?}");
        }
    }
}

impl Drop for TrackerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn detect_compositor() -> Compositor {
    if let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
        log::info!("Detected Hyprland (sig={sig})");
        Compositor::Hyprland(sig)
    } else if std::env::var("XDG_CURRENT_DESKTOP")
        .map(|d| d.to_uppercase().contains("KDE"))
        .unwrap_or(false)
    {
        log::info!("Detected KDE/KWin");
        Compositor::KWin
    } else {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        log::warn!("Unknown compositor (XDG_CURRENT_DESKTOP={desktop}), window walking disabled");
        Compositor::Unknown
    }
}

/// Start the appropriate tracker backend on a background thread.
///
/// The callback should enqueue the snapshot rather than doing substantial work:
/// it executes on the backend thread (or, for KWin, its Tokio runtime thread).
pub fn spawn(publish: impl Fn(WindowSnapshot) + Send + Sync + 'static) -> TrackerHandle {
    let publish: Publisher = Arc::new(publish);
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped_tx, stopped) = std::sync::mpsc::channel();
    match detect_compositor() {
        Compositor::Hyprland(sig) => {
            let backend_stop = stop.clone();
            std::thread::spawn(move || {
                hyprland::run(sig, publish, backend_stop);
                let _ = stopped_tx.send(());
            });
        }
        Compositor::KWin => {
            let backend_stop = stop.clone();
            std::thread::spawn(move || {
                let runtime = match tokio::runtime::Runtime::new() {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        log::error!("Could not start KWin tracker runtime: {error}");
                        let _ = stopped_tx.send(());
                        return;
                    }
                };
                while !backend_stop.load(Ordering::Relaxed) {
                    if let Err(error) =
                        runtime.block_on(kwin::run(publish.clone(), backend_stop.clone()))
                    {
                        log::warn!("KWin tracker failed: {error}; retrying");
                    }
                    for _ in 0..20 {
                        if backend_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                let _ = stopped_tx.send(());
            });
        }
        Compositor::Unknown => drop(stopped_tx),
    }
    TrackerHandle { stop, stopped }
}
