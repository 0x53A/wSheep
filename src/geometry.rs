//! Output geometry in the global compositor coordinate space, plus helpers to
//! convert between a single global pet position and each surface's local coords.

use egui::{Pos2, Rect, Vec2};

/// One monitor's placement in the global compositor coordinate space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputGeometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl OutputGeometry {
    pub fn global_rect(&self) -> Rect {
        Rect::from_min_size(
            Pos2::new(self.x as f32, self.y as f32),
            Vec2::new(self.width as f32, self.height as f32),
        )
    }

    #[allow(dead_code)] // handy utility, not currently on a hot path
    pub fn contains(&self, global: Pos2) -> bool {
        global.x >= self.x as f32
            && global.x < (self.x + self.width) as f32
            && global.y >= self.y as f32
            && global.y < (self.y + self.height) as f32
    }

    /// Does a global-space rect touch this output at all?
    pub fn intersects_rect(&self, global: Rect) -> bool {
        self.global_rect().intersects(global)
    }

    /// Global point -> this surface's local (egui) coordinates.
    pub fn global_to_local(&self, global: Pos2) -> Pos2 {
        Pos2::new(global.x - self.x as f32, global.y - self.y as f32)
    }

    /// This surface's local (egui) point -> global coordinates.
    pub fn local_to_global(&self, local: Pos2) -> Pos2 {
        Pos2::new(local.x + self.x as f32, local.y + self.y as f32)
    }
}
