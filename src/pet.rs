//! One desktop pet: position + animation state, stepped by our own physics.
//!
//! We drive the eSheep animation graph (from `model`) but supply the environment
//! ourselves: what's a floor, what's a window top-edge to walk on, when to fall.
//! The `only=` conditions on transitions are answered against a [`Desktop`]
//! snapshot the main owner loop builds from output + window geometry.

use crate::model::{Action, Condition, Model, Vars};
use crate::rng::Rng;
use egui::{Pos2, Rect, Vec2, pos2, vec2};

/// How close the feet must be to a surface to count as standing on it.
const SUPPORT_EPS: f32 = 4.0;
const FOOT_EPS: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    Floor,
    Window,
    Taskbar,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_world() -> Desktop {
        Desktop {
            bounds: Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 800.0)),
            floors: Vec::new(),
            work_bottom: 800.0,
            ledges: Vec::new(),
        }
    }

    #[test]
    fn single_frame_airborne_transition_completes() {
        let model = Model::load().unwrap();
        let world = empty_world();
        let mut pet = Pet::spawn(&model, &world, vec2(40.0, 40.0));
        pet.pos = pos2(500.0, 200.0);
        pet.set_anim(51);

        assert!(matches!(
            pet.do_step(&model, &world),
            Some(StepDirective::Next(52))
        ));
    }

    #[test]
    fn jump_down_transitions_while_airborne() {
        let model = Model::load().unwrap();
        let world = empty_world();
        let mut pet = Pet::spawn(&model, &world, vec2(40.0, 40.0));
        pet.pos = pos2(500.0, 200.0);
        pet.set_anim(44);

        for _ in 0..7 {
            assert!(pet.do_step(&model, &world).is_none());
        }
        assert!(matches!(
            pet.do_step(&model, &world),
            Some(StepDirective::Next(45))
        ));
    }

    #[test]
    fn repeated_single_frame_animation_progresses() {
        assert_eq!(sequence_progress(1, 0, 20, 0, 0), 0.0);
        assert!((sequence_progress(1, 0, 20, 10, 0) - 10.0 / 19.0).abs() < 0.001);
        assert_eq!(sequence_progress(1, 0, 20, 19, 0), 1.0);
    }

    #[test]
    fn window_edge_triggers_at_leading_foot() {
        let world = Desktop {
            bounds: Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 800.0)),
            floors: Vec::new(),
            work_bottom: 800.0,
            ledges: vec![(100.0, 200.0, 300.0, SurfaceKind::Window)],
        };

        assert_eq!(
            world.ledge_edge_crossed(300.0, 183.0, 199.0, 185.0, 201.0, 2.0),
            Some(200.0)
        );
    }

    #[test]
    fn non_burning_meteor_descent_ignores_window() {
        let model = Model::load().unwrap();
        let world = Desktop {
            bounds: Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 800.0)),
            floors: Vec::new(),
            work_bottom: 800.0,
            ledges: vec![(100.0, 900.0, 300.0, SurfaceKind::Window)],
        };
        let mut pet = Pet::spawn(&model, &world, vec2(40.0, 40.0));
        pet.pos = pos2(500.0, 259.0);
        pet.set_anim(21);

        assert!(pet.do_step(&model, &world).is_none());
        assert_eq!(pet.anim_id(), 21);
        assert_eq!(pet.pos.y, 261.0);
    }

    #[test]
    fn meteor_enters_from_outside_right_without_being_snapped_to_wall() {
        let model = Model::load().unwrap();
        let world = empty_world();
        let mut pet = Pet::spawn(&model, &world, vec2(40.0, 40.0));
        pet.pos = pos2(1010.0, 200.0);
        pet.set_anim(21);

        assert!(pet.do_step(&model, &world).is_none());
        assert_eq!(pet.pos.x, 1008.0);
    }

    #[test]
    fn stationary_pet_outside_desktop_is_clamped_to_nearest_wall() {
        let model = Model::load().unwrap();
        let world = empty_world();
        let mut pet = Pet::spawn(&model, &world, vec2(40.0, 40.0));
        pet.pos = pos2(1010.0, 200.0);
        pet.set_anim(5);

        assert!(matches!(
            pet.do_step(&model, &world),
            Some(StepDirective::Next(9))
        ));
        assert_eq!(pet.pos.x, 960.0);
    }

    #[test]
    fn meteor_starts_burning_before_reaching_taskbar_floor() {
        let model = Model::load().unwrap();
        let world = Desktop {
            bounds: Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 800.0)),
            floors: vec![(0.0, 1000.0, 760.0)],
            work_bottom: 760.0,
            ledges: Vec::new(),
        };
        // Spawn 3 and animation 21 use the same randS. Their expressions are
        // designed so animation 22 begins at a fixed height for every randS.
        for rand_s in [10.0, 60.0, 89.0] {
            let mut pet = Pet::spawn(&model, &world, vec2(40.0, 40.0));
            pet.rand_s = rand_s;
            pet.pos = pos2(
                1010.0,
                world.work_bottom / 2.0 - rand_s * world.work_bottom / 2.0 / 120.0 - pet.size.y,
            );
            pet.set_anim(21);

            let mut started_burning = false;
            for _ in 0..400 {
                pet.step(&model, &world, 32.0);
                if pet.anim_id() == 22 {
                    started_burning = true;
                    assert!(pet.pos.y + pet.size.y < world.work_bottom);
                }
                if pet.anim_id() == 47 {
                    break;
                }
            }

            assert!(started_burning, "randS={rand_s}");
            assert_eq!(pet.anim_id(), 47, "randS={rand_s}");
            assert_eq!(pet.pos.y + pet.size.y, world.work_bottom, "randS={rand_s}");
        }
    }
}

/// A snapshot of the walkable world in global compositor coordinates.
pub struct Desktop {
    /// Union of all monitors.
    pub bounds: Rect,
    /// Per-monitor effective floor spans as `(x0, x1, y)`. For an output with a
    /// bottom panel, `y` is the panel top; otherwise it is the output bottom.
    pub floors: Vec<(f32, f32, f32)>,
    /// Bottom of the usable work area (global y): the top of a bottom panel/taskbar
    /// if one spans the screen, else `bounds.bottom()`. This is eSheep's `areaH`
    /// bottom — where floor-level spawns rest, so they sit on the panel, not behind it.
    pub work_bottom: f32,
    /// Window/panel top edges as `(x0, x1, y, kind)` — the ledges the pet walks on.
    pub ledges: Vec<(f32, f32, f32, SurfaceKind)>,
}

impl Desktop {
    /// Surfaces (floor + window tops) that horizontally overlap `[x0, x1]`,
    /// as `(y, kind)`.
    fn surfaces_under(&self, x0: f32, x1: f32) -> Vec<(f32, SurfaceKind)> {
        let mut out = Vec::new();
        for &(fx0, fx1, fy) in &self.floors {
            if x1 > fx0 && x0 < fx1 {
                out.push((fy, SurfaceKind::Floor));
            }
        }
        for &(lx0, lx1, ly, kind) in &self.ledges {
            if x1 > lx0 && x0 < lx1 {
                out.push((ly, kind));
            }
        }
        out
    }

    /// The surface the feet are currently resting on, if any.
    fn support(&self, feet_y: f32, x0: f32, x1: f32) -> Option<(f32, SurfaceKind)> {
        self.surfaces_under(x0, x1)
            .into_iter()
            .filter(|(y, _)| (feet_y - *y).abs() <= SUPPORT_EPS)
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap())
    }

    fn ledge_edge_crossed(
        &self,
        feet_y: f32,
        prev_x0: f32,
        prev_x1: f32,
        new_x0: f32,
        new_x1: f32,
        vx: f32,
    ) -> Option<f32> {
        if vx == 0.0 {
            return None;
        }
        let crossed = |sx0: f32, sx1: f32, sy: f32| {
            if (feet_y - sy).abs() > SUPPORT_EPS {
                return None;
            }
            let was_on = prev_x1 > sx0 && prev_x0 < sx1;
            if !was_on {
                return None;
            }
            if vx < 0.0 && prev_x0 >= sx0 && new_x0 <= sx0 {
                Some(sx0)
            } else if vx > 0.0 && prev_x1 <= sx1 && new_x1 >= sx1 {
                Some(sx1)
            } else {
                None
            }
        };

        let window_edge = self
            .ledges
            .iter()
            .filter(|(_, _, _, kind)| *kind == SurfaceKind::Window)
            .filter_map(|&(lx0, lx1, ly, _)| crossed(lx0, lx1, ly));

        window_edge.min_by(|a, b| a.partial_cmp(b).unwrap())
    }

    /// Falling from `prev_feet` to `new_feet`: the first surface crossed, if any.
    fn landing(
        &self,
        prev_feet: f32,
        new_feet: f32,
        x0: f32,
        x1: f32,
    ) -> Option<(f32, SurfaceKind)> {
        if new_feet <= prev_feet {
            return None;
        }
        self.surfaces_under(x0, x1)
            .into_iter()
            .filter(|(y, _)| *y >= prev_feet - SUPPORT_EPS && *y <= new_feet)
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap())
    }
}

fn foot_half_width(size: Vec2) -> f32 {
    (size.x * 0.2).clamp(2.0, 8.0)
}

fn foot_span_at(pos_x: f32, size: Vec2) -> (f32, f32) {
    let center = pos_x + size.x * 0.5;
    let half = foot_half_width(size);
    (center - half, center + half)
}

/// Progress through the complete repeated sequence, rather than just the current
/// pass. This matters for one-frame animations that accelerate or fade over many
/// repeats (the burning fall and black-sheep fade are both encoded this way).
fn sequence_progress(
    frame_count: usize,
    repeat_from: usize,
    repeat: u32,
    loop_count: u32,
    frame_idx: usize,
) -> f32 {
    let frame_count = frame_count.max(1);
    let repeat_from = repeat_from.min(frame_count - 1);
    let loop_len = frame_count - repeat_from;
    let repeat = repeat.max(1) as usize;
    let total_steps = frame_count + repeat.saturating_sub(1) * loop_len;
    let elapsed = if loop_count == 0 {
        frame_idx.min(frame_count - 1)
    } else {
        frame_count
            + (loop_count as usize - 1) * loop_len
            + frame_idx.saturating_sub(repeat_from).min(loop_len - 1)
    };

    if total_steps <= 1 {
        0.0
    } else {
        (elapsed as f32 / (total_steps - 1) as f32).clamp(0.0, 1.0)
    }
}

/// Result of a step, so the app can react (e.g. despawn).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PetOutcome {
    Alive,
    /// Reached the `kill` animation / left the world — remove it.
    Dead,
}

pub struct StepResult {
    pub outcome: PetOutcome,
    pub children: Vec<Pet>,
}

enum StepDirective {
    Next(u32),
    /// End this pet immediately. Used for terminal child-effect animations; primary
    /// sheep keep looping when the model has no eligible transition.
    Dead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WallSide {
    Left,
    Right,
}

/// Precomputed environment answers for the current rest position — a `Copy`
/// snapshot so transition-picking closures don't need to borrow `self`.
#[derive(Clone, Copy)]
struct CondCtx {
    supported: bool,
    on_window: bool,
    on_floor: bool,
    on_vertical: bool,
}

impl CondCtx {
    fn met(&self, c: Condition) -> bool {
        match c {
            Condition::None => true,
            Condition::Window => self.on_window,
            Condition::Taskbar => self.on_floor,
            Condition::Horizontal => self.supported,
            Condition::Vertical => self.on_vertical,
        }
    }
}

pub struct Pet {
    /// Global top-left of the sprite.
    pub pos: Pos2,
    /// Sprite tile size.
    pub size: Vec2,
    pub opacity: f32,
    /// Horizontal mirror (walking right vs left).
    pub flip: bool,
    pub grabbed: bool,
    primary: bool,
    /// Coordinate frame used by the model's screen/area expressions. Collision
    /// remains global, but animation timing and child placement stay monitor-local.
    home: Rect,
    home_work_bottom: f32,

    anim: u32,
    frame_idx: usize,
    loop_count: u32,
    repeat_target: Option<u32>,
    timer_ms: f32,
    offset_y: f32,
    wall_side: Option<WallSide>,
    child_spawned_for: Option<u32>,
    /// Where in the current sequence we are, for start→end interpolation.
    progress: f32,
    /// `randS` from the eSheep model: sampled once for a spawn and shared with
    /// child effects so related position/duration expressions stay aligned.
    rand_s: f32,
    rng: Rng,
}

impl Pet {
    /// Spawn a new pet using the model's weighted spawn table. `tile_size` is the
    /// decoded sprite tile size (the app knows it from the sheet).
    pub fn spawn(model: &Model, world: &Desktop, tile_size: Vec2) -> Pet {
        let mut rng = Rng::new();
        let rand_s = 10.0 + rng.range(80.0).floor();
        let mut pet = Pet {
            pos: world.bounds.center(),
            size: tile_size,
            opacity: 1.0,
            flip: false,
            grabbed: false,
            primary: true,
            home: world.bounds,
            home_work_bottom: world.work_bottom,
            anim: 1,
            frame_idx: 0,
            loop_count: 0,
            repeat_target: None,
            timer_ms: 0.0,
            offset_y: 0.0,
            wall_side: None,
            child_spawned_for: None,
            progress: 0.0,
            rand_s,
            rng,
        };
        pet.apply_spawn(model, world);
        pet
    }

    /// Position the pet according to a weighted-random spawn entry.
    pub fn apply_spawn(&mut self, model: &Model, world: &Desktop) {
        // Sample the spawn target first (borrows rng), then evaluate its position.
        let (x_expr, y_expr, start) = match model.pick_spawn(&mut self.rng) {
            Some(s) => (s.x.clone(), s.y.clone(), s.start_anim),
            None => return,
        };
        let vars = self.vars();
        let x = x_expr.eval(&vars);
        let y = y_expr.eval(&vars);
        self.pos = pos2(world.bounds.left() + x, world.bounds.top() + y);
        self.set_anim(start);
    }

    fn vars(&mut self) -> Vars {
        Vars {
            screen_w: self.home.width(),
            screen_h: self.home.height(),
            area_w: self.home.width(),
            // Work-area height excludes the bottom panel so floor spawns rest on the
            // taskbar (`areaH - imageH`) rather than behind it at the screen bottom.
            area_h: self.home_work_bottom - self.home.top(),
            image_w: self.size.x,
            image_h: self.size.y,
            image_x: self.pos.x - self.home.left(),
            image_y: self.pos.y - self.home.top(),
            random: self.rng.range(100.0),
            rand_s: self.rand_s,
        }
    }

    fn set_anim(&mut self, id: u32) {
        self.anim = id;
        self.frame_idx = 0;
        self.loop_count = 0;
        self.repeat_target = None;
        self.timer_ms = 0.0;
        self.progress = 0.0;
        self.child_spawned_for = None;
    }

    /// Current animation id (debug).
    pub fn anim_id(&self) -> u32 {
        self.anim
    }

    pub fn is_interactive(&self) -> bool {
        // eSheep child forms are decoration tied to a parent animation, not draggable
        // pets. We keep the same interaction model even though children live in the
        // same Vec for rendering/stepping simplicity.
        self.primary
    }

    pub fn is_primary(&self) -> bool {
        self.primary
    }

    pub(crate) fn home_rect(&self) -> Rect {
        self.home
    }

    /// Current sprite tile index into the sheet.
    pub fn current_tile(&self, model: &Model) -> u32 {
        model
            .animations
            .get(&self.anim)
            .and_then(|a| a.sequence.frames.get(self.frame_idx).copied())
            .unwrap_or(0)
    }

    /// Whether the current sprite should be mirrored for drawing.
    pub fn render_flip(&self, model: &Model) -> bool {
        let Some(anim) = model.animations.get(&self.anim) else {
            return self.flip;
        };
        match (anim.name.as_str(), self.wall_side) {
            // The vertical-up tiles are drawn with feet on the left in the base image.
            ("vertical_walk_up", Some(WallSide::Right)) => true,
            ("vertical_walk_up", Some(WallSide::Left)) => false,
            // The vertical-down tiles are drawn with feet on the right in the base image.
            ("vertical_walk_down", Some(WallSide::Right)) => false,
            ("vertical_walk_down", Some(WallSide::Left)) => true,
            _ => self.flip,
        }
    }

    /// Draw rect in global coordinates, including the vertical offset.
    pub fn global_rect(&self) -> Rect {
        Rect::from_min_size(self.pos + vec2(0.0, self.offset_y), self.size)
    }

    pub fn grab(&mut self, model: &Model) {
        self.grabbed = true;
        // eSheep "drag" animation, if present.
        if model.animations.contains_key(&4) {
            self.set_anim(4);
        }
    }

    pub fn release(&mut self, model: &Model) {
        self.grabbed = false;
        // Fall after release.
        if model.animations.contains_key(&5) {
            self.set_anim(5);
        }
    }

    /// Snapshot the environment conditions at the current rest position.
    fn cond_ctx(&self, world: &Desktop) -> CondCtx {
        let feet = self.pos.y + self.size.y;
        let (x0, x1) = foot_span_at(self.pos.x, self.size);
        let support = world.support(feet, x0, x1);
        CondCtx {
            supported: support.is_some(),
            on_window: matches!(support, Some((_, SurfaceKind::Window))),
            on_floor: matches!(
                support,
                Some((_, SurfaceKind::Floor | SurfaceKind::Taskbar))
            ),
            on_vertical: self.pos.x <= world.bounds.left() + SUPPORT_EPS
                || x1 >= world.bounds.right() - SUPPORT_EPS,
        }
    }

    /// Advance the pet by `dt` milliseconds. Returns whether it's still alive.
    pub fn step(&mut self, model: &Model, world: &Desktop, dt: f32) -> StepResult {
        let Some(anim) = model.animations.get(&self.anim) else {
            self.set_anim(1);
            return StepResult {
                outcome: PetOutcome::Alive,
                children: Vec::new(),
            };
        };

        if anim.name == "kill" && self.loop_count > 0 {
            return StepResult {
                outcome: PetOutcome::Dead,
                children: Vec::new(),
            };
        }

        let mut children = self.spawn_children(model);

        // While grabbed the app owns our position; just animate in place.
        if self.grabbed {
            self.advance_timer_only(anim, dt);
            return StepResult {
                outcome: PetOutcome::Alive,
                children,
            };
        }

        let interval = self.lerp_interval(anim).max(16.0);
        self.timer_ms += dt;
        let mut steps = 0;
        while self.timer_ms >= interval && steps < 8 {
            self.timer_ms -= interval;
            steps += 1;
            if let Some(directive) = self.do_step(model, world) {
                match directive {
                    StepDirective::Next(next) => {
                        self.set_anim(next);
                        children.extend(self.spawn_children(model));
                        return StepResult {
                            outcome: PetOutcome::Alive,
                            children,
                        };
                    }
                    StepDirective::Dead => {
                        return StepResult {
                            outcome: PetOutcome::Dead,
                            children,
                        };
                    }
                }
            }
        }
        StepResult {
            outcome: PetOutcome::Alive,
            children,
        }
    }

    /// One discrete animation step: move, resolve collisions, advance the frame,
    /// and possibly return a transition target.
    fn do_step(&mut self, model: &Model, world: &Desktop) -> Option<StepDirective> {
        let anim = model.animations.get(&self.anim)?.clone();
        let prev_feet = self.pos.y + self.size.y;
        let (prev_x0, prev_x1) = foot_span_at(self.pos.x, self.size);
        let prev_ctx = self.cond_ctx(world);

        // Interpolated movement for this step.
        let vars = self.vars();
        let repeat = (*self
            .repeat_target
            .get_or_insert_with(|| anim.sequence.repeat.eval(&vars).max(0.0) as u32))
        .max(1);
        self.progress = sequence_progress(
            anim.sequence.frames.len(),
            anim.sequence.repeat_from as usize,
            repeat,
            self.loop_count,
            self.frame_idx,
        );
        let dir = if self.flip { -1.0 } else { 1.0 };
        let vx = self.lerp(anim.start.vx.eval(&vars), anim.end.vx.eval(&vars)) * dir;
        let vy = self.lerp(anim.start.vy.eval(&vars), anim.end.vy.eval(&vars));
        self.offset_y = self.lerp(
            anim.start.offset_y.eval(&vars),
            anim.end.offset_y.eval(&vars),
        );
        self.opacity = self.lerp(anim.start.opacity, anim.end.opacity);

        self.pos.x += vx;
        self.pos.y += vy;
        // An off-screen pet is clamped unless it is moving inward as part of an
        // entrance animation.
        let mut hit_border = false;
        let mut hit_wall = None;
        if vx <= 0.0 && self.pos.x < world.bounds.left() {
            self.pos.x = world.bounds.left();
            hit_wall = Some(WallSide::Left);
            hit_border = true;
        }
        if vx >= 0.0 && self.pos.x + self.size.x > world.bounds.right() {
            self.pos.x = world.bounds.right() - self.size.x;
            hit_wall = Some(WallSide::Right);
            hit_border = true;
        }
        if hit_wall.is_some() {
            self.wall_side = hit_wall;
        } else if !self.cond_ctx(world).on_vertical {
            self.wall_side = None;
        }

        // Resolve landing while descending and window-edge transitions while walking.
        let new_feet = self.pos.y + self.size.y;
        let (x0, x1) = foot_span_at(self.pos.x, self.size);
        let ledge_edge = if vy.abs() <= f32::EPSILON {
            world.ledge_edge_crossed(prev_feet, prev_x0, prev_x1, x0, x1, vx)
        } else {
            None
        };
        if let Some((surface_y, kind)) = world.landing(prev_feet, new_feet, x0, x1) {
            let landing_ctx = CondCtx {
                supported: true,
                on_window: kind == SurfaceKind::Window,
                on_floor: matches!(kind, SurfaceKind::Floor | SurfaceKind::Taskbar),
                on_vertical: false,
            };
            if let Some(next) =
                crate::model::pick(&anim.border, &mut self.rng, |c| landing_ctx.met(c))
            {
                self.pos.y = surface_y - self.size.y;
                return Some(StepDirective::Next(next));
            }
        } else if let Some(edge_x) = ledge_edge {
            let half = foot_half_width(self.size);
            self.pos.x = if vx < 0.0 {
                edge_x + half - self.size.x * 0.5 + FOOT_EPS
            } else {
                edge_x - half - self.size.x * 0.5 - FOOT_EPS
            };
            hit_border = true;
        }

        // Falling/parachuting sheep move down and must pass through freely, but a
        // sheep climbing a side wall needs the screen top to stop it (→ top_walk)
        // instead of climbing off into the void.
        if vy < 0.0 && self.pos.y < world.bounds.top() {
            self.pos.y = world.bounds.top();
            hit_border = true;
        }

        let border_ctx = if ledge_edge.is_some() {
            prev_ctx
        } else {
            self.cond_ctx(world)
        };
        if hit_border
            && let Some(next) =
                crate::model::pick(&anim.border, &mut self.rng, |c| border_ctx.met(c))
        {
            return Some(StepDirective::Next(next));
        }

        // Take a gravity transition when nothing supports the feet.
        let ctx = self.cond_ctx(world);
        if !ctx.supported
            && !anim.gravity.is_empty()
            && let Some(next) = crate::model::pick(&anim.gravity, &mut self.rng, |c| ctx.met(c))
        {
            return Some(StepDirective::Next(next));
        }

        self.frame_idx += 1;
        if self.frame_idx >= anim.sequence.frames.len() {
            // End of one pass.
            for a in &anim.sequence.actions {
                match a {
                    Action::Flip => self.flip = !self.flip,
                }
            }
            self.loop_count += 1;
            // `repeat` is the number of passes; `repeat="0"` means play once (min 1).
            if self.loop_count >= repeat {
                // Sequence complete -> weighted transition.
                if let Some(next) =
                    crate::model::pick(&anim.sequence.next, &mut self.rng, |c| ctx.met(c))
                {
                    return Some(StepDirective::Next(next));
                }
                // A terminal child animation is an effect expiring. Without this,
                // empty/partial terminal frames such as the end of the UFO/bath or
                // black-sheep gag would loop as standalone fragments.
                if !self.primary {
                    return Some(StepDirective::Dead);
                }
                // No eligible transition: restart to keep animating.
                self.frame_idx = 0;
                self.loop_count = 0;
            } else {
                self.frame_idx = anim.sequence.repeat_from as usize;
            }
        }
        None
    }

    fn advance_timer_only(&mut self, anim: &crate::model::Animation, dt: f32) {
        let interval = anim.start.interval_ms.max(16.0);
        self.timer_ms += dt;
        while self.timer_ms >= interval {
            self.timer_ms -= interval;
            self.frame_idx += 1;
            if self.frame_idx >= anim.sequence.frames.len() {
                self.frame_idx = anim.sequence.repeat_from as usize;
            }
        }
    }

    fn lerp(&self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.progress
    }

    fn lerp_interval(&self, anim: &crate::model::Animation) -> f32 {
        self.lerp(anim.start.interval_ms, anim.end.interval_ms)
    }

    fn spawn_children(&mut self, model: &Model) -> Vec<Pet> {
        if self.child_spawned_for == Some(self.anim) {
            return Vec::new();
        }
        let matching: Vec<_> = model
            .childs
            .iter()
            .filter(|child| child.animation_id == self.anim)
            .cloned()
            .collect();
        if matching.is_empty() {
            return Vec::new();
        }

        self.child_spawned_for = Some(self.anim);
        let parent_flip = self.render_flip(model);
        let vars = self.vars();
        matching
            .into_iter()
            .filter_map(|child| {
                if !model.animations.contains_key(&child.next) {
                    return None;
                }
                let local_x = child.x.eval(&vars);
                let local_y = child.y.eval(&vars);
                // Child coordinates in the XML are screen-local, just like primary
                // spawns. desktopPet mirrors child X around the display when the
                // parent faces the other way, keeping paired effects symmetrical.
                let global_x = if parent_flip {
                    self.home.right() - local_x - self.size.x
                } else {
                    self.home.left() + local_x
                };
                let mut pet = Pet {
                    pos: pos2(global_x, self.home.top() + local_y),
                    size: self.size,
                    opacity: 1.0,
                    flip: parent_flip,
                    grabbed: false,
                    primary: false,
                    home: self.home,
                    home_work_bottom: self.home_work_bottom,
                    anim: child.next,
                    frame_idx: 0,
                    loop_count: 0,
                    repeat_target: None,
                    timer_ms: 0.0,
                    offset_y: 0.0,
                    wall_side: None,
                    child_spawned_for: None,
                    progress: 0.0,
                    rand_s: self.rand_s,
                    rng: Rng::new(),
                };
                if let Some(anim) = model.animations.get(&pet.anim) {
                    pet.opacity = anim.start.opacity;
                    pet.offset_y = anim.start.offset_y.eval(&vars);
                }
                Some(pet)
            })
            .collect()
    }
}
