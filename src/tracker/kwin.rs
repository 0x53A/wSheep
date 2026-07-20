//! KWin backend: inject a JS script over D-Bus that enumerates windows and calls
//! back into our service whenever geometry changes. Uses the KWin 6 scripting API.

use super::{Publisher, WindowInfo};
use serde::Deserialize;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use zbus::{connection, interface};

/// KWin JavaScript: report window geometry, and re-report on every relevant change.
const KWIN_SCRIPT: &str = r#"
function isVisible(w) {
    try {
        if (w.minimized) return false;
        if (!w.onAllDesktops) {
            var current = w.output
                ? workspace.currentDesktopForScreen(w.output)
                : workspace.currentDesktop;
            var desktops = w.desktops || [];
            var onCurrentDesktop = false;
            for (var d = 0; d < desktops.length; d++) {
                if (desktops[d] === current ||
                    (current && String(desktops[d].id) === String(current.id))) {
                    onCurrentDesktop = true;
                    break;
                }
            }
            if (!onCurrentDesktop) return false;
        }
        var activities = w.activities || [];
        if (activities.length > 0 &&
            activities.indexOf(workspace.currentActivity) < 0) return false;
        // Keep docks so the physics layer can classify panels and taskbars.
        if (w.toolbar === true) return false;
        if (w.splash === true) return false;
        var geo = w.frameGeometry;
        if (geo.width < 10 || geo.height < 10) return false;
        return true;
    } catch(e) { return false; }
}

function sendWindowData() {
    try {
        // Stacking order (bottom -> top): index gives each window a z value so we
        // can trim ledges hidden behind a window in front.
        var order = workspace.stackingOrder;
        var zmap = {};
        for (var s = 0; s < order.length; s++) {
            zmap[String(order[s].internalId)] = s;
        }
        var activeId = "";
        try {
            if (workspace.activeWindow) activeId = String(workspace.activeWindow.internalId);
        } catch(e) {}
        var wins = workspace.windowList();
        var data = [];
        for (var i = 0; i < wins.length; i++) {
            var w = wins[i];
            if (isVisible(w)) {
                var geo = w.frameGeometry;
                var id = String(w.internalId);
                data.push({
                    id: id,
                    class: w.resourceClass || "",
                    x: Math.round(geo.x),
                    y: Math.round(geo.y),
                    w: Math.round(geo.width),
                    h: Math.round(geo.height),
                    z: (zmap[id] !== undefined ? zmap[id] : 0),
                    active: (id === activeId),
                    dock: (w.dock === true)
                });
            }
        }
        callDBus(
            "org.wsheep",
            "/WindowTracker",
            "org.wsheep.WindowTracker",
            "UpdateWindows",
            JSON.stringify(data)
        );
    } catch(e) {
        console.error("wsheep kwin: " + e);
    }
}

function connectWindow(w) {
    try {
        w.frameGeometryChanged.connect(sendWindowData);
        w.minimizedChanged.connect(sendWindowData);
        w.desktopsChanged.connect(sendWindowData);
        w.activitiesChanged.connect(sendWindowData);
    } catch(e) {}
}

workspace.windowList().forEach(connectWindow);

workspace.windowAdded.connect(function(w) {
    connectWindow(w);
    sendWindowData();
});
workspace.windowRemoved.connect(sendWindowData);
workspace.currentDesktopChanged.connect(sendWindowData);
workspace.currentActivityChanged.connect(sendWindowData);
// Raise/lower changes occlusion without moving anything, so re-report on restack.
try { workspace.stackingOrderChanged.connect(sendWindowData); } catch(e) {}
// Alt-Tab to/from fullscreen can change what visually occludes ledges without a
// geometry change, and some KWin versions do not emit stackingOrderChanged for it.
try { workspace.activeWindowChanged.connect(sendWindowData); } catch(e) {}

sendWindowData();
"#;

#[derive(Deserialize)]
struct KWinWindowData {
    id: String,
    class: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    #[serde(default)]
    z: i32,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    dock: bool,
}

struct WindowTrackerService {
    publish: Publisher,
}

#[interface(name = "org.wsheep.WindowTracker")]
impl WindowTrackerService {
    fn update_windows(&self, json: String) {
        match serde_json::from_str::<Vec<KWinWindowData>>(&json) {
            Ok(data) => {
                let list: Vec<WindowInfo> = data
                    .into_iter()
                    .filter(|w| w.w > 0 && w.h > 0)
                    .map(|w| WindowInfo {
                        id: w.id,
                        class: w.class,
                        x: w.x,
                        y: w.y,
                        width: w.w,
                        height: w.h,
                        z: w.z,
                        active: w.active,
                        dock: w.dock,
                    })
                    .collect();
                log::debug!("KWin reported {} windows", list.len());
                (self.publish)(list);
            }
            Err(e) => log::warn!("Failed to parse KWin window data: {e}"),
        }
    }
}

struct ScriptFile(PathBuf);

impl ScriptFile {
    fn create() -> anyhow::Result<Self> {
        let path = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("wsheep-kwin-{}.js", std::process::id()));
        let mut file = std::fs::File::create(&path)?;
        // From this point, a partial write is removed if initialization fails.
        let script = Self(path);
        file.write_all(KWIN_SCRIPT.as_bytes())?;
        Ok(script)
    }
}

impl Drop for ScriptFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("Could not remove KWin script file: {error}");
        }
    }
}

pub(super) async fn run(publish: Publisher, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
    // Expose the D-Bus service the KWin script calls into.
    let service = WindowTrackerService { publish };
    let conn = connection::Builder::session()?
        .name("org.wsheep")?
        .serve_at("/WindowTracker", service)?
        .build()
        .await?;

    // The file persists while the script is active and is removed on every exit
    // path, including failed initialization and KWin reconnects.
    let script_file = ScriptFile::create()?;
    let script_path = script_file.0.to_string_lossy();

    let scripting_proxy = zbus::Proxy::new(
        &conn,
        "org.kde.KWin",
        "/Scripting",
        "org.kde.kwin.Scripting",
    )
    .await?;
    let dbus_proxy = zbus::fdo::DBusProxy::new(&conn).await?;
    let kwin_name = zbus::names::BusName::try_from("org.kde.KWin")?;
    let kwin_owner = dbus_proxy.get_name_owner(kwin_name.clone()).await?;

    // Unload any stale instance first (ignore errors).
    let _: Result<bool, _> = scripting_proxy.call("unloadScript", &("wsheep",)).await;

    let script_id: i32 = scripting_proxy
        .call("loadScript", &(&*script_path, "wsheep"))
        .await?;
    if script_id < 0 {
        anyhow::bail!("KWin rejected the tracker script");
    }
    log::info!("KWin script loaded (id={script_id})");

    if let Err(error) = scripting_proxy.call::<_, _, ()>("start", &()).await {
        let _: Result<bool, _> = scripting_proxy.call("unloadScript", &("wsheep",)).await;
        return Err(error.into());
    }

    match dbus_proxy.get_name_owner(kwin_name.clone()).await {
        Ok(owner) if owner == kwin_owner => {}
        Ok(_) => {
            let _: Result<bool, _> = scripting_proxy.call("unloadScript", &("wsheep",)).await;
            anyhow::bail!("KWin restarted while the tracker script was starting");
        }
        Err(error) => {
            let _: Result<bool, _> = scripting_proxy.call("unloadScript", &("wsheep",)).await;
            return Err(error.into());
        }
    }

    // A unique-name comparison detects even a restart that completes between polls.
    let outcome = loop {
        for _ in 0..20 {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        match dbus_proxy.get_name_owner(kwin_name.clone()).await {
            Ok(owner) if owner == kwin_owner => {}
            Ok(_) => break Err(anyhow::anyhow!("KWin D-Bus owner changed")),
            Err(error) => break Err(anyhow::anyhow!("KWin disappeared: {error}")),
        }
    };

    match scripting_proxy
        .call::<_, _, bool>("unloadScript", &("wsheep",))
        .await
    {
        Ok(_) => log::info!("KWin script unloaded"),
        Err(error) => log::warn!("Could not unload KWin script: {error}"),
    }
    outcome
}
