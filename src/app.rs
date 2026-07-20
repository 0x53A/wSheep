//! Shared world state + the per-surface egui view.
//!
//! One transparent fullscreen layer surface per output, with a single global pet
//! list. Each surface draws pets that intersect it, so a sheep can straddle a
//! monitor bezel. The main loop owns physics; surfaces only handle input and draw.

mod world;

use crate::geometry::OutputGeometry;
use crate::model::Model;
use crate::pet::{Desktop, Pet, PetOutcome};
use crate::signals;
use crate::tracker::WindowSnapshot;
use egui::{
    Color32, ColorImage, Context, Frame, Rect, Stroke, StrokeKind, TextureHandle, TextureOptions,
    Vec2, pos2, vec2,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wayapp::{CompositeAlphaMode, PresentMode, SurfaceOptions, WgpuColor};

/// Never keep more than this many sheep alive (safety valve).
const MAX_PETS: usize = 120;

fn squared_distance_to_rect(point: egui::Pos2, rect: Rect) -> f32 {
    let dx = if point.x < rect.left() {
        rect.left() - point.x
    } else if point.x > rect.right() {
        point.x - rect.right()
    } else {
        0.0
    };
    let dy = if point.y < rect.top() {
        rect.top() - point.y
    } else if point.y > rect.bottom() {
        point.y - rect.bottom()
    } else {
        0.0
    };
    dx * dx + dy * dy
}

pub type SharedRef = Rc<RefCell<Shared>>;

#[derive(Clone, Copy)]
struct DragState {
    pet_index: usize,
    output_id: u32,
    offset: Vec2,
}

pub struct Shared {
    pub model: Rc<Model>,
    pub image: Rc<ColorImage>,
    pub tile_size: Vec2,
    pub windows: WindowSnapshot,
    pub pets: Vec<Pet>,
    pub outputs: HashMap<u32, OutputGeometry>,
    dragging: Option<DragState>,
    spawn_cursor: usize,
}

impl Shared {
    pub fn new(model: Rc<Model>, image: Rc<ColorImage>) -> Shared {
        let [w, h] = image.size;
        let tile_size = vec2(
            w as f32 / model.tiles_x.max(1) as f32,
            h as f32 / model.tiles_y.max(1) as f32,
        );
        Shared {
            model,
            image,
            tile_size,
            windows: Vec::new(),
            pets: Vec::new(),
            outputs: HashMap::new(),
            dragging: None,
            spawn_cursor: 0,
        }
    }

    fn desktop_bounds(&self) -> Rect {
        self.outputs
            .values()
            .map(|g| g.global_rect())
            .reduce(|a, b| a.union(b))
            .unwrap_or_else(|| Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 1080.0)))
    }

    /// Build a snapshot of the walkable world in global coordinates.
    pub fn desktop(&self) -> Desktop {
        self.desktop_for_bounds(self.desktop_bounds())
    }

    fn desktop_for_bounds(&self, bounds: Rect) -> Desktop {
        let outputs: Vec<_> = self.outputs.values().copied().collect();
        world::build(bounds, &outputs, &self.windows, self.tile_size)
    }

    fn output_for_spawn(&mut self, at: Option<(i32, i32)>) -> Option<OutputGeometry> {
        let mut outputs: Vec<_> = self.outputs.iter().map(|(id, g)| (*id, *g)).collect();
        outputs.sort_by_key(|(id, _)| *id);
        if outputs.is_empty() {
            return None;
        }

        if let Some((x, y)) = at {
            let point = pos2(x as f32, y as f32);
            if let Some((_, output)) = outputs.iter().find(|(_, g)| g.contains(point)) {
                return Some(*output);
            }

            return outputs
                .into_iter()
                .min_by(|(_, a), (_, b)| {
                    let da = squared_distance_to_rect(point, a.global_rect());
                    let db = squared_distance_to_rect(point, b.global_rect());
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(_, output)| output);
        }

        let output = outputs[self.spawn_cursor % outputs.len()].1;
        self.spawn_cursor = self.spawn_cursor.wrapping_add(1);
        Some(output)
    }

    pub fn spawn_one(&mut self, at: Option<(i32, i32)>) {
        let output = self.output_for_spawn(at);
        let world = output
            .map(|output| self.desktop_for_bounds(output.global_rect()))
            .unwrap_or_else(|| self.desktop());
        let pet = Pet::spawn(&self.model, &world, self.tile_size);
        log::info!(
            "SHEEP spawned at global {:?}; anim={}; world bounds {:?}; tile {:?}",
            pet.pos,
            pet.anim_id(),
            world.bounds,
            self.tile_size
        );
        self.push_pet(pet);
    }

    fn push_pet(&mut self, pet: Pet) {
        while self.pets.len() >= MAX_PETS {
            let removed = self
                .pets
                .iter()
                .rposition(|existing| !existing.is_primary())
                .unwrap_or(0);
            self.pets.remove(removed);
            self.dragging = self.dragging.and_then(|mut drag| {
                if drag.pet_index == removed {
                    None
                } else {
                    if drag.pet_index > removed {
                        drag.pet_index -= 1;
                    }
                    Some(drag)
                }
            });
        }
        self.pets.push(pet);
    }

    /// Remove an output and cancel a pointer grab originating from its surface.
    pub fn remove_output(&mut self, output_id: u32) -> Option<OutputGeometry> {
        let removed = self.outputs.remove(&output_id);
        if self
            .dragging
            .is_some_and(|drag| drag.output_id == output_id)
            && let Some(drag) = self.dragging.take()
            && let Some(pet) = self.pets.get_mut(drag.pet_index)
        {
            pet.release(&self.model);
        }
        removed
    }

    /// Keep pets reachable after hot-unplugging a monitor.
    pub fn relocate_after_output_removal(&mut self, removed_outputs: &[OutputGeometry]) {
        let output_rects: Vec<_> = self
            .outputs
            .values()
            .map(OutputGeometry::global_rect)
            .collect();
        if output_rects.is_empty() {
            return;
        }

        for pet in &mut self.pets {
            let pet_rect = pet.global_rect();
            let came_from_removed_output = removed_outputs.iter().any(|removed| {
                let removed = removed.global_rect();
                removed.intersects(pet_rect) || removed == pet.home_rect()
            });
            if !came_from_removed_output {
                continue;
            }
            if output_rects
                .iter()
                .any(|output| output.intersects(pet_rect))
            {
                continue;
            }

            let center = pet_rect.center();
            let nearest = output_rects.iter().min_by(|left, right| {
                squared_distance_to_rect(center, **left)
                    .partial_cmp(&squared_distance_to_rect(center, **right))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            if let Some(output) = nearest {
                let max_x = (output.right() - pet.size.x).max(output.left());
                let max_y = (output.bottom() - pet.size.y).max(output.top());
                pet.pos.x = pet.pos.x.clamp(output.left(), max_x);
                pet.pos.y = pet.pos.y.clamp(output.top(), max_y);
            }
        }
    }

    /// Advance physics, process spawn requests, and remove expired effects.
    pub fn step(&mut self, dt_ms: f32) {
        let requested = signals::take_spawns();
        for at in requested.iter().copied() {
            self.spawn_one(at);
        }
        let world = self.desktop();
        let model = self.model.clone();
        let mut dead: Vec<usize> = Vec::new();
        let mut children = Vec::new();
        for (i, pet) in self.pets.iter_mut().enumerate() {
            let result = pet.step(&model, &world, dt_ms);
            children.extend(result.children);
            if result.outcome == PetOutcome::Dead {
                dead.push(i);
            }
        }

        // Periodic state for diagnosing physics and window-tracking problems.
        static DBG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = DBG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if log::log_enabled!(log::Level::Debug) && n.is_multiple_of(30) {
            let ledge_ys: Vec<i32> = world.ledges.iter().map(|l| l.2 as i32).collect();
            let docks = self.windows.iter().filter(|window| window.dock).count();
            match self.pets.first() {
                Some(p) => log::debug!(
                    "step#{n} pets={} work_bottom={:.0} docks={docks} ledges={:?} | pet0 anim={} name={} pos=({:.0},{:.0}) opacity={:.2}",
                    self.pets.len(),
                    world.work_bottom,
                    ledge_ys,
                    p.anim_id(),
                    self.model
                        .animations
                        .get(&p.anim_id())
                        .map(|a| a.name.as_str())
                        .unwrap_or("?"),
                    p.pos.x,
                    p.pos.y,
                    p.opacity,
                ),
                None => log::debug!("step#{n} no pets; ledges={ledge_ys:?}"),
            }
        }
        // Don't reindex while a drag is holding a pet by index.
        if self.dragging.is_none() {
            for i in dead.into_iter().rev() {
                self.pets.remove(i);
            }
        }
        for child in children {
            // Children are visual effects from the eSheep model (flowers, UFO/bath,
            // mirrored black sheep). They share the global safety cap but are marked
            // non-primary so they are evicted before normal sheep.
            self.push_pet(child);
        }
    }
}

/// Per-output surface view.
pub struct SheepApp {
    pub output_id: u32,
    pub shared: SharedRef,
    texture: Option<TextureHandle>,
}

impl SheepApp {
    pub fn new(output_id: u32, shared: SharedRef) -> SheepApp {
        SheepApp {
            output_id,
            shared,
            texture: None,
        }
    }

    pub fn surface_options() -> SurfaceOptions {
        SurfaceOptions {
            clear_color: WgpuColor::TRANSPARENT,
            present_mode: PresentMode::Fifo,
            alpha_mode: CompositeAlphaMode::PreMultiplied,
        }
    }

    pub fn init(&mut self, ctx: &Context) {
        let image = self.shared.borrow().image.clone();
        self.texture =
            Some(ctx.load_texture("sheep-sheet", (*image).clone(), TextureOptions::NEAREST));
    }

    /// This surface's geometry, if known.
    fn geom(&self) -> Option<OutputGeometry> {
        self.shared.borrow().outputs.get(&self.output_id).copied()
    }

    // `CentralPanel::show(ctx, …)` is the only top-level draw call; egui's
    // deprecation hint (`show_inside`) needs a parent Ui we don't have.
    #[allow(deprecated)]
    pub fn ui(&mut self, ctx: &Context) {
        ctx.set_visuals(egui::Visuals {
            panel_fill: Color32::TRANSPARENT,
            window_fill: Color32::TRANSPARENT,
            ..egui::Visuals::dark()
        });

        let Some(geom) = self.geom() else { return };

        // Physics is scheduled by the owner loop in `main`; this surface only
        // handles dragging and drawing the current state.
        self.handle_drag(ctx, &geom);

        let texture = self.texture.clone();
        let shared = self.shared.borrow();
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                let painter = ui.painter();
                let debug = std::env::var("WSHEEP_DEBUG").is_ok();

                if let Some(tex) = &texture {
                    for pet in &shared.pets {
                        let grect = pet.global_rect();
                        if !geom.intersects_rect(grect) {
                            continue;
                        }
                        let local_min = geom.global_to_local(grect.min);
                        let rect = Rect::from_min_size(local_min, grect.size());
                        let mut uv = shared.model.tile_uv(pet.current_tile(&shared.model));
                        if pet.render_flip(&shared.model) {
                            uv = Rect::from_min_max(
                                pos2(uv.max.x, uv.min.y),
                                pos2(uv.min.x, uv.max.y),
                            );
                        }
                        let tint = Color32::from_white_alpha((pet.opacity * 255.0) as u8);
                        painter.image(tex.id(), rect, uv, tint);
                        if debug {
                            painter.rect_stroke(
                                rect,
                                0.0_f32,
                                Stroke::new(2.0_f32, Color32::from_rgb(0, 255, 0)),
                                StrokeKind::Outside,
                            );
                        }
                    }
                }
            });

        // Keep the loop ticking even with zero pets, so tray clicks stay responsive.
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }

    fn handle_drag(&mut self, ctx: &Context, geom: &OutputGeometry) {
        let (pressed, released, ppos) = ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
            )
        });
        let Some(local) = ppos else { return };
        let global = geom.local_to_global(local);

        let mut shared = self.shared.borrow_mut();

        if pressed && shared.dragging.is_none() {
            // Topmost pet under the cursor (last drawn = last in vec).
            let hit = shared
                .pets
                .iter()
                .rposition(|p| p.is_interactive() && p.global_rect().contains(global));
            if let Some(idx) = hit {
                let offset = shared.pets[idx].pos - global;
                let model = shared.model.clone();
                shared.pets[idx].grab(&model);
                shared.dragging = Some(DragState {
                    pet_index: idx,
                    output_id: self.output_id,
                    offset,
                });
            }
        }

        if let Some(drag) = shared.dragging {
            if let Some(pet) = shared.pets.get_mut(drag.pet_index) {
                pet.pos = global + drag.offset;
            }
            if released {
                let model = shared.model.clone();
                if let Some(pet) = shared.pets.get_mut(drag.pet_index) {
                    pet.release(&model);
                }
                shared.dragging = None;
            }
        }
    }

    /// Input regions (local coords) so only the sheep are clickable — or the whole
    /// surface while dragging, so the pointer grab isn't lost mid-fling.
    pub fn input_regions(&self) -> Option<Vec<(i32, i32, i32, i32)>> {
        let shared = self.shared.borrow();
        let geom = shared.outputs.get(&self.output_id).copied()?;

        if shared.dragging.is_some() {
            return Some(vec![(0, 0, geom.width, geom.height)]);
        }

        let mut regions = Vec::new();
        for pet in &shared.pets {
            if !pet.is_interactive() {
                continue;
            }
            let grect = pet.global_rect();
            if !geom.intersects_rect(grect) {
                continue;
            }
            let local = geom.global_to_local(grect.min);
            let pad = 4.0;
            regions.push((
                (local.x - pad) as i32,
                (local.y - pad) as i32,
                (grect.width() + 2.0 * pad) as i32,
                (grect.height() + 2.0 * pad) as i32,
            ));
        }
        Some(regions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared_state() -> Shared {
        let model = Rc::new(Model::load().unwrap());
        let (rgba, size) = Model::decode_sheet().unwrap();
        let image = Rc::new(ColorImage::from_rgba_unmultiplied(size, &rgba));
        Shared::new(model, image)
    }

    #[test]
    fn removing_drag_origin_releases_and_relocates_pet() {
        let left = OutputGeometry {
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
        };
        let right = OutputGeometry { x: 1000, ..left };
        let mut shared = shared_state();
        shared.outputs.insert(1, left);
        shared.outputs.insert(2, right);

        let world = shared.desktop_for_bounds(left.global_rect());
        let mut pet = Pet::spawn(&shared.model, &world, shared.tile_size);
        pet.pos = pos2(400.0, 400.0);
        pet.grab(&shared.model);
        shared.pets.push(pet);
        shared.dragging = Some(DragState {
            pet_index: 0,
            output_id: 1,
            offset: Vec2::ZERO,
        });

        let removed = shared.remove_output(1).unwrap();
        shared.relocate_after_output_removal(&[removed]);

        assert!(shared.dragging.is_none());
        assert!(!shared.pets[0].grabbed);
        assert!(right.global_rect().intersects(shared.pets[0].global_rect()));
    }
}
