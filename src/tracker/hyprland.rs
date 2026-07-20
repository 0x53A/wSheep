//! Hyprland backend: query `j/clients` over IPC and subscribe to compositor events.

use super::{Publisher, WindowInfo, WindowSnapshot};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Deserialize)]
struct WorkspaceRef {
    id: i32,
}

#[derive(Deserialize)]
struct HyprClient {
    address: String,
    class: String,
    at: (i32, i32),
    size: (i32, i32),
    workspace: WorkspaceRef,
    monitor: i32,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    minimized: bool,
    #[serde(rename = "focusHistoryID")]
    focus_history_id: Option<i32>,
}

#[derive(Deserialize)]
struct HyprMonitor {
    id: i32,
    #[serde(rename = "activeWorkspace")]
    active_workspace: WorkspaceRef,
    #[serde(rename = "specialWorkspace")]
    special_workspace: Option<WorkspaceRef>,
}

#[derive(Deserialize)]
struct HyprIntOption {
    #[serde(rename = "int")]
    value: i32,
}

fn hypr_base(signature: &str) -> String {
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        let p = format!("{runtime}/hypr/{signature}");
        if std::path::Path::new(&p).exists() {
            return p;
        }
    }
    format!("/tmp/hypr/{signature}")
}

fn socket_path(signature: &str) -> String {
    format!("{}/.socket.sock", hypr_base(signature))
}

fn event_socket_path(signature: &str) -> String {
    format!("{}/.socket2.sock", hypr_base(signature))
}

fn ipc_query(signature: &str, command: &str) -> anyhow::Result<String> {
    let mut stream = UnixStream::connect(socket_path(signature))?;
    stream.write_all(command.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

fn query_border_size(signature: &str) -> i32 {
    ipc_query(signature, "j/getoption general:border_size")
        .ok()
        .and_then(|r| serde_json::from_str::<HyprIntOption>(&r).ok())
        .map(|o| o.value)
        .unwrap_or(0)
}

/// Monitor id -> visible normal and special workspace ids.
fn query_visible_workspaces(signature: &str) -> anyhow::Result<HashMap<i32, Vec<i32>>> {
    let response = ipc_query(signature, "j/monitors")?;
    let monitors: Vec<HyprMonitor> = serde_json::from_str(&response)?;
    Ok(monitors
        .into_iter()
        .map(|monitor| {
            let mut visible = vec![monitor.active_workspace.id];
            if let Some(special) = monitor.special_workspace
                && special.id != 0
            {
                visible.push(special.id);
            }
            (monitor.id, visible)
        })
        .collect())
}

fn query_clients(signature: &str, border: i32) -> anyhow::Result<WindowSnapshot> {
    // Retain the previous snapshot if monitor visibility cannot be queried; treating
    // an unknown workspace set as "all visible" exposes windows from other workspaces.
    let visible_workspaces = query_visible_workspaces(signature)?;
    let response = ipc_query(signature, "j/clients")?;
    let clients: Vec<HyprClient> = serde_json::from_str(&response)?;
    Ok(clients
        .into_iter()
        .filter(|c| {
            if c.hidden || c.minimized || c.size.0 <= 0 || c.size.1 <= 0 {
                return false;
            }
            match visible_workspaces.get(&c.monitor) {
                Some(workspaces) => workspaces.contains(&c.workspace.id),
                None => true,
            }
        })
        .enumerate()
        .map(|(i, c)| {
            // `at` is the content position; the border extends outward by `border` px.
            // `j/clients` is returned in stacking order (bottom -> top), so the array
            // index doubles as the z value for occlusion trimming.
            WindowInfo {
                id: c.address,
                class: c.class,
                x: c.at.0 - border,
                y: c.at.1 - border,
                width: c.size.0 + 2 * border,
                height: c.size.1 + 2 * border,
                z: i as i32,
                active: c.focus_history_id == Some(0),
                dock: false,
            }
        })
        .collect())
}

fn is_relevant_event(line: &str) -> bool {
    [
        "openwindow",
        "closewindow",
        "movewindow",
        "minimize",
        "changefloatingmode",
        "workspace",
        "activespecial",
        "focusedmon",
        "fullscreen",
        "activewindow",
    ]
    .iter()
    .any(|event| line.starts_with(event))
}

fn refresh(signature: &str, border: i32, publish: &Publisher, previous: &mut WindowSnapshot) {
    match query_clients(signature, border) {
        Ok(snapshot) if snapshot != *previous => {
            *previous = snapshot.clone();
            publish(snapshot);
        }
        Ok(_) => {}
        Err(error) => log::warn!("Hyprland query failed: {error}"),
    }
}

fn consume_events(
    signature: &str,
    border: i32,
    publish: &Publisher,
    previous: &mut WindowSnapshot,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let event_path = event_socket_path(signature);
    let stream = UnixStream::connect(&event_path)?;
    stream.set_read_timeout(Some(Duration::from_millis(150)))?;
    log::info!("Connected to Hyprland event socket");

    let mut reader = BufReader::new(stream);
    while !stop.load(Ordering::Relaxed) {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => anyhow::bail!("Hyprland event socket closed"),
            Ok(_) if is_relevant_event(&line) => {
                refresh(signature, border, publish, previous);
            }
            Ok(_) => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                // Hyprland has no continuous move/resize event, so the read timeout
                // doubles as the geometry polling clock.
                refresh(signature, border, publish, previous);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(super) fn run(signature: String, publish: Publisher, stop: Arc<AtomicBool>) {
    let border = query_border_size(&signature);
    log::info!("Hyprland border_size={border}");

    let mut previous = Vec::new();
    refresh(&signature, border, &publish, &mut previous);
    log::info!("Hyprland: found {} windows initially", previous.len());

    while !stop.load(Ordering::Relaxed) {
        if let Err(error) =
            consume_events(&signature, border, &publish, &mut previous, stop.as_ref())
        {
            log::warn!("Hyprland event connection lost: {error}; reconnecting");
            // Keep snapshots reasonably fresh even while the event socket is down.
            refresh(&signature, border, &publish, &mut previous);
            for _ in 0..10 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}
