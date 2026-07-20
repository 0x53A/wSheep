//! Convert output and compositor-window snapshots into physics surfaces.

use crate::geometry::OutputGeometry;
use crate::pet::{Desktop, SurfaceKind};
use crate::tracker::WindowInfo;
use egui::{Rect, Vec2, pos2};

/// Vertical correction for panels whose compositor geometry includes a shadow or
/// floating margin. Read once so physics remains deterministic during a run.
fn dock_top_offset() -> f32 {
    use std::sync::OnceLock;

    static OFFSET: OnceLock<f32> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        std::env::var("WSHEEP_DOCK_OFFSET")
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0.0)
    })
}

fn is_own_overlay(window: &WindowInfo) -> bool {
    let class = window.class.trim().to_ascii_lowercase();
    class == "wsheep" || class.ends_with(".wsheep")
}

fn output_bounds_for(window: &WindowInfo, outputs: &[OutputGeometry], fallback: Rect) -> Rect {
    let center = pos2(
        window.x as f32 + window.width as f32 * 0.5,
        window.y as f32 + window.height as f32 * 0.5,
    );
    outputs
        .iter()
        .map(OutputGeometry::global_rect)
        .find(|rect| rect.contains(center))
        .unwrap_or(fallback)
}

fn visual_rank(window: &WindowInfo, input_index: usize) -> (bool, i32, usize) {
    // Focus is a stronger signal than compositor z-order during Alt-Tab and
    // fullscreen transitions. Input order is the stable final tie-breaker.
    (window.active, window.z, input_index)
}

fn overlaps_area(left: Rect, right: Rect) -> bool {
    left.left() < right.right()
        && left.right() > right.left()
        && left.top() < right.bottom()
        && left.bottom() > right.top()
}

struct WindowRole<'a> {
    info: &'a WindowInfo,
    can_be_ledge: bool,
    can_occlude: bool,
    is_dock: bool,
    is_floor: bool,
    output_bounds: Rect,
    visual_rank: (bool, i32, usize),
}

fn classify_windows<'a>(
    bounds: Rect,
    outputs: &[OutputGeometry],
    windows: &'a [WindowInfo],
) -> Vec<WindowRole<'a>> {
    windows
        .iter()
        .enumerate()
        .map(|(input_index, window)| {
            let own_overlay = is_own_overlay(window);
            let output_bounds = output_bounds_for(window, outputs, bounds);
            let nearly_full = window.width as f32 >= output_bounds.width() * 0.9
                && window.height as f32 >= output_bounds.height() * 0.85;
            let x0 = window.x as f32;
            let x1 = x0 + window.width as f32;
            let bottom = window.y as f32 + window.height as f32;
            let is_floor = window.dock
                && x1 > output_bounds.left()
                && x0 < output_bounds.right()
                && bottom >= output_bounds.bottom() - 2.0
                && window.width as f32 >= output_bounds.width() * 0.5;
            WindowRole {
                info: window,
                can_be_ledge: !own_overlay
                    && !is_floor
                    && window.y as f32 > output_bounds.top() + 1.0
                    && !nearly_full,
                can_occlude: !own_overlay,
                is_dock: window.dock,
                is_floor,
                output_bounds,
                visual_rank: visual_rank(window, input_index),
            }
        })
        .collect()
}

/// Subtract the open interval `(cut0, cut1)` from `[x0, x1]` segments.
fn subtract_interval(segments: &[(f32, f32)], cut0: f32, cut1: f32) -> Vec<(f32, f32)> {
    let mut remaining = Vec::new();
    for &(start, end) in segments {
        if cut1 <= start || cut0 >= end {
            remaining.push((start, end));
            continue;
        }
        if cut0 > start {
            remaining.push((start, cut0));
        }
        if cut1 < end {
            remaining.push((cut1, end));
        }
    }
    remaining
}

pub(super) fn build(
    bounds: Rect,
    outputs: &[OutputGeometry],
    windows: &[WindowInfo],
    tile_size: Vec2,
) -> Desktop {
    let min_ledge_width = (tile_size.x * 0.5).max(4.0);
    let dock_offset = dock_top_offset();
    let classified = classify_windows(bounds, outputs, windows);

    // A bottom panel is the effective floor for its entire output, matching
    // eSheep's use of the OS working-area bottom. Other docks remain ledges.
    let floors: Vec<_> = outputs
        .iter()
        .map(OutputGeometry::global_rect)
        .filter(|rect| overlaps_area(*rect, bounds))
        .map(|rect| {
            let floor_y = classified
                .iter()
                .filter(|role| role.is_floor && role.output_bounds == rect)
                .map(|role| role.info.y as f32 + dock_offset)
                .fold(rect.bottom(), f32::min);
            (rect.left(), rect.right(), floor_y)
        })
        .collect();

    let work_bottom = floors
        .iter()
        .filter(|(x0, x1, _)| *x1 > bounds.left() && *x0 < bounds.right())
        .map(|(_, _, y)| *y)
        .fold(bounds.bottom(), f32::min);

    let mut ledges = Vec::new();
    for role in &classified {
        if !role.can_be_ledge {
            continue;
        }
        let window = role.info;

        let x0 = window.x as f32;
        let x1 = x0 + window.width as f32;
        if x1 <= bounds.left() || x0 >= bounds.right() {
            continue;
        }

        let ledge_y = window.y as f32 + if role.is_dock { dock_offset } else { 0.0 };
        let mut segments = vec![(x0, x1)];

        // Panels are compositor-layer surfaces and remain above normal windows.
        if !role.is_dock {
            for occluder_role in &classified {
                let occluder = occluder_role.info;
                if occluder.id == window.id
                    || occluder_role.is_dock
                    || !occluder_role.can_occlude
                    || occluder_role.visual_rank <= role.visual_rank
                {
                    continue;
                }

                let occluder_y0 = occluder.y as f32;
                let occluder_y1 = occluder_y0 + occluder.height as f32;
                if occluder_y0 <= ledge_y && occluder_y1 > ledge_y {
                    let occluder_x0 = occluder.x as f32;
                    let occluder_x1 = occluder_x0 + occluder.width as f32;
                    segments = subtract_interval(&segments, occluder_x0, occluder_x1);
                }
            }
        }

        let kind = if role.is_dock {
            SurfaceKind::Taskbar
        } else {
            SurfaceKind::Window
        };
        ledges.extend(
            segments
                .into_iter()
                .filter(|(start, end)| end - start >= min_ledge_width)
                .map(|(start, end)| (start, end, ledge_y, kind)),
        );
    }

    Desktop {
        bounds,
        floors,
        work_bottom,
        ledges,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    fn window(id: &str, x: i32, y: i32, width: i32, height: i32, z: i32) -> WindowInfo {
        WindowInfo {
            id: id.into(),
            class: "example".into(),
            x,
            y,
            width,
            height,
            z,
            active: false,
            dock: false,
        }
    }

    #[test]
    fn active_window_occludes_a_higher_stale_z_order() {
        let output = OutputGeometry {
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
        };
        let candidate = window("candidate", 100, 300, 400, 300, 10);
        let mut active = window("active", 150, 200, 200, 500, 0);
        active.active = true;

        let desktop = build(
            output.global_rect(),
            &[output],
            &[candidate, active],
            vec2(40.0, 40.0),
        );
        let pieces: Vec<_> = desktop
            .ledges
            .iter()
            .filter(|ledge| ledge.2 == 300.0)
            .map(|ledge| (ledge.0, ledge.1))
            .collect();

        assert_eq!(pieces, vec![(100.0, 150.0), (350.0, 500.0)]);
    }

    #[test]
    fn a_panel_on_another_output_does_not_change_spawn_area() {
        let left = OutputGeometry {
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
        };
        let right = OutputGeometry { x: 1000, ..left };
        let mut right_panel = window("panel", 1000, 760, 1000, 40, 100);
        right_panel.dock = true;

        let desktop = build(
            left.global_rect(),
            &[left, right],
            &[right_panel],
            vec2(40.0, 40.0),
        );

        assert_eq!(desktop.work_bottom, 800.0);
        assert_eq!(desktop.floors, vec![(0.0, 1000.0, 800.0)]);
    }

    #[test]
    fn bottom_panel_becomes_the_outputs_absolute_floor() {
        let output = OutputGeometry {
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
        };
        let mut panel = window("panel", 100, 760, 800, 40, 100);
        panel.dock = true;

        let desktop = build(output.global_rect(), &[output], &[panel], vec2(40.0, 40.0));

        assert_eq!(desktop.work_bottom, 760.0);
        assert_eq!(desktop.floors, vec![(0.0, 1000.0, 760.0)]);
        assert!(
            desktop
                .ledges
                .iter()
                .all(|ledge| ledge.3 != SurfaceKind::Taskbar)
        );
    }
}
