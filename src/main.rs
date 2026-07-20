//! wSheep — a Wayland desktop pet. One transparent fullscreen layer-shell overlay
//! per monitor; a global list of sheep that walk on tracked windows and can be
//! dragged between screens; a tray icon to spawn more.

mod app;
mod geometry;
mod model;
mod pet;
mod rng;
mod signals;
mod tracker;
mod tray;

use app::{SharedRef, SheepApp};
use geometry::OutputGeometry;
use log::{info, warn};
use model::Model;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerSurface,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayapp::{Application, DispatchToken, EguiSurfaceState, Proxy, WaylandEvent, WlOutput};

const PHYSICS_INTERVAL: Duration = Duration::from_millis(16);

/// Per-output surface + its egui view.
struct OutputSurface {
    surface_state: EguiSurfaceState<LayerSurface>,
    app: SheepApp,
    wl_output: WlOutput,
    input_regions: Option<Vec<(i32, i32, i32, i32)>>,
    initialized: bool,
    geometry_ready: bool,
}

fn geometry_of(app: &Application, output: &WlOutput) -> OutputGeometry {
    if let Some(info) = app.output_info(output) {
        let (x, y) = info.logical_position.unwrap_or(info.location);
        OutputGeometry {
            x,
            y,
            width: info.logical_size.map(|s| s.0).unwrap_or(0),
            height: info.logical_size.map(|s| s.1).unwrap_or(0),
        }
    } else {
        OutputGeometry {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        }
    }
}

fn create_surface_for_output(
    app: &Application,
    output: &WlOutput,
    output_id: u32,
    shared: SharedRef,
) -> OutputSurface {
    let geometry = geometry_of(app, output);
    let geometry_ready = geometry.width > 0 && geometry.height > 0;
    if geometry_ready {
        shared.borrow_mut().outputs.insert(output_id, geometry);
    }
    info!(
        "Output {output_id}: ({}, {}) {}x{} ready={geometry_ready}",
        geometry.x, geometry.y, geometry.width, geometry.height
    );

    let layer_surface = app.layer_shell.create_layer_surface(
        &app.qh,
        app.compositor_state.create_surface(&app.qh),
        Layer::Overlay,
        Some("wsheep"),
        Some(output),
    );
    layer_surface.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer_surface.set_size(0, 0);
    layer_surface.set_margin(0, 0, 0, 0);
    layer_surface.commit();

    let surface_state =
        EguiSurfaceState::new_with_options(app, layer_surface, 1, 1, SheepApp::surface_options());

    OutputSurface {
        surface_state,
        app: SheepApp::new(output_id, shared),
        wl_output: output.clone(),
        input_regions: None,
        initialized: false,
        geometry_ready,
    }
}

/// Apply a surface's input regions (only the sheep are clickable; whole surface
/// while dragging; empty = fully click-through).
fn update_input_region(app: &Application, surface: &mut OutputSurface) {
    if let Some(regions) = surface.app.input_regions() {
        if surface.input_regions.as_ref() == Some(&regions) {
            return;
        }

        let wl_surface = surface.surface_state.wl_surface();
        let region = app
            .compositor_state
            .wl_compositor()
            .create_region(&app.qh, ());
        for &(x, y, w, h) in &regions {
            region.add(x, y, w, h);
        }
        wl_surface.set_input_region(Some(&region));
        region.destroy();
        wl_surface.commit();
        surface.input_regions = Some(regions);
    }
}

fn reconcile_outputs(
    app: &Application,
    surfaces: &mut HashMap<u32, OutputSurface>,
    shared: &SharedRef,
    next_id: &mut u32,
) {
    let current: HashMap<u32, WlOutput> = app
        .outputs()
        .map(|output| (output.id().protocol_id(), output))
        .collect();

    let gone: Vec<u32> = surfaces
        .iter()
        .filter(|(_, surface)| !current.contains_key(&surface.wl_output.id().protocol_id()))
        .map(|(id, _)| *id)
        .collect();
    let mut removed_geometries = Vec::new();
    for id in gone {
        info!("Output {id} removed");
        surfaces.remove(&id);
        if let Some(geometry) = shared.borrow_mut().remove_output(id) {
            removed_geometries.push(geometry);
        }
    }

    for (protocol_id, output) in &current {
        let existing = surfaces
            .iter()
            .find(|(_, surface)| surface.wl_output.id().protocol_id() == *protocol_id)
            .map(|(id, _)| *id);

        if let Some(id) = existing {
            let geometry = geometry_of(app, output);
            if geometry.width > 0 && geometry.height > 0 {
                shared.borrow_mut().outputs.insert(id, geometry);
                if let Some(surface) = surfaces.get_mut(&id) {
                    surface.geometry_ready = true;
                }
            }
        } else {
            let surface = create_surface_for_output(app, output, *next_id, shared.clone());
            surfaces.insert(*next_id, surface);
            *next_id = next_id.wrapping_add(1);
        }
    }

    if !removed_geometries.is_empty() {
        shared
            .borrow_mut()
            .relocate_after_output_removal(&removed_geometries);
    }
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,wgpu_core=error,wgpu_hal=error,naga=error,sctk=error,zbus=warn,tracing=warn",
    ))
    .init();

    // Load the eSheep model + decode the sprite sheet.
    let model = Rc::new(Model::load()?);
    let (rgba, size) = Model::decode_sheet()?;
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
    let tiles = (model.tiles_x, model.tiles_y);
    let image = Rc::new(color_image);

    // Shared world state.
    let shared: SharedRef = Rc::new(RefCell::new(app::Shared::new(model, image.clone())));

    // Tray icon (icon rendered from a sprite tile).
    let icon = tray::build_icon(&image, tiles.0, tiles.1, 0)
        .map(|i| vec![i])
        .unwrap_or_default();
    ksni::TrayService::new(tray::SheepTray { icon }).spawn();

    // One sheep to start with.
    signals::request_spawn(None);

    // Ctrl-C: first = clean quit, second = force.
    let _ = ctrlc::set_handler(|| {
        if signals::QUIT.load(Ordering::SeqCst) {
            std::process::abort();
        }
        signals::QUIT.store(true, Ordering::SeqCst);
    });

    enum AppEvent {
        WaylandDispatch(DispatchToken),
        WindowsUpdated,
    }
    let (tx, rx) = std::sync::mpsc::channel::<AppEvent>();

    // Trackers act as producers; the main loop remains the sole owner of world
    // state. The one-slot latest-value mailbox coalesces geometry storms while a
    // compositor window is being dragged.
    let pending_windows = Arc::new(Mutex::new(None::<tracker::WindowSnapshot>));
    let tracker_pending_windows = pending_windows.clone();
    let tracker_tx = tx.clone();
    let tracker = tracker::spawn(move |snapshot| {
        let should_wake = tracker_pending_windows
            .lock()
            .map(|mut pending| {
                let should_wake = pending.is_none();
                *pending = Some(snapshot);
                should_wake
            })
            .unwrap_or(false);
        if should_wake {
            let _ = tracker_tx.send(AppEvent::WindowsUpdated);
        }
    });

    let mut app = Application::new(move |token| {
        let _ = tx.send(AppEvent::WaylandDispatch(token));
    });

    let mut surfaces: HashMap<u32, OutputSurface> = HashMap::new();
    let mut next_id: u32 = 0;

    for output in app.outputs().collect::<Vec<_>>() {
        let surface = create_surface_for_output(&app, &output, next_id, shared.clone());
        surfaces.insert(next_id, surface);
        next_id += 1;
    }

    app.run_dispatcher();

    let mut last_tick = Instant::now();
    let mut next_tick = last_tick + PHYSICS_INTERVAL;

    loop {
        if signals::QUIT.load(Ordering::SeqCst) {
            info!("Quit requested");
            break;
        }

        let timeout = next_tick.saturating_duration_since(Instant::now());
        let events = match rx.recv_timeout(timeout) {
            Ok(AppEvent::WaylandDispatch(token)) => Some(app.dispatch_pending(token)),
            Ok(AppEvent::WindowsUpdated) => {
                if let Some(snapshot) = pending_windows
                    .lock()
                    .ok()
                    .and_then(|mut pending| pending.take())
                {
                    shared.borrow_mut().windows = snapshot;
                }
                None
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };

        if let Some(events) = &events
            && events.iter().any(|event| {
                matches!(
                    event,
                    WaylandEvent::OutputCreated(_)
                        | WaylandEvent::OutputUpdated(_)
                        | WaylandEvent::OutputDestroyed(_)
                )
            })
        {
            reconcile_outputs(&app, &mut surfaces, &shared, &mut next_id);
        }

        // Physics is scheduled by this owner loop rather than queued as messages.
        // A stall produces one clamped step, not a backlog of obsolete tick events.
        let now = Instant::now();
        if now >= next_tick {
            let dt_ms = (now - last_tick).as_secs_f32() * 1000.0;
            last_tick = now;
            next_tick = now + PHYSICS_INTERVAL;
            if !shared.borrow().outputs.is_empty() {
                shared.borrow_mut().step(dt_ms.clamp(0.0, 100.0));
            }
        }

        if let Some(events) = events {
            for surface in surfaces.values_mut() {
                if !surface.geometry_ready {
                    continue;
                }
                let sheep_app = &mut surface.app;
                let initialized = &mut surface.initialized;
                surface
                    .surface_state
                    .handle_events(&mut app, &events, &mut |ui| {
                        let ctx = ui.ctx();
                        if !*initialized {
                            sheep_app.init(ctx);
                            *initialized = true;
                        }
                        sheep_app.ui(ctx);
                    });
                update_input_region(&app, surface);
            }
        }
    }

    // Best-effort clean shutdown with a watchdog (wgpu drop can hang).
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(5));
        warn!("Shutdown timed out, forcing exit");
        unsafe { libc::_exit(0) };
    });
    tracker.shutdown(Duration::from_secs(1));
    drop(surfaces);
    drop(shared);
    std::thread::sleep(std::time::Duration::from_millis(200));
    drop(app);
    Ok(())
}
