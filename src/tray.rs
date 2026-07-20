//! Taskbar / system-tray icon. Left-click (activate) spawns a sheep; the menu has
//! explicit "New sheep" and "Quit" entries. Communicates with the main loop via
//! the atomics in `signals`.

use crate::signals;
use std::sync::atomic::Ordering;

pub struct SheepTray {
    /// A custom icon rendered from the sprite sheet (empty = fall back to a themed name).
    pub icon: Vec<ksni::Icon>,
}

impl ksni::Tray for SheepTray {
    fn id(&self) -> String {
        "wsheep".into()
    }

    fn title(&self) -> String {
        "wSheep".into()
    }

    fn icon_name(&self) -> String {
        if self.icon.is_empty() {
            "applications-graphics".into()
        } else {
            String::new()
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "wSheep".into(),
            description: "Click to spawn a sheep".into(),
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
        }
    }

    /// Left-click on the tray icon spawns a sheep.
    fn activate(&mut self, x: i32, y: i32) {
        signals::request_spawn(Some((x, y)));
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: "wSheep".into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "New sheep".into(),
                icon_name: "list-add".into(),
                activate: Box::new(|_: &mut Self| {
                    signals::request_spawn(None);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|_: &mut Self| {
                    signals::QUIT.store(true, Ordering::SeqCst);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Build a tray icon (ARGB32) from one tile of the sprite sheet.
pub fn build_icon(
    image: &egui::ColorImage,
    tiles_x: u32,
    tiles_y: u32,
    tile: u32,
) -> Option<ksni::Icon> {
    let [w, h] = image.size;
    let tw = w / tiles_x.max(1) as usize;
    let th = h / tiles_y.max(1) as usize;
    if tw == 0 || th == 0 {
        return None;
    }
    let col = (tile % tiles_x) as usize;
    let row = (tile / tiles_x).min(tiles_y.saturating_sub(1)) as usize;
    let (ox, oy) = (col * tw, row * th);

    let mut data = Vec::with_capacity(tw * th * 4);
    for y in 0..th {
        for x in 0..tw {
            let px = image.pixels[(oy + y) * w + (ox + x)];
            // StatusNotifierItem wants ARGB32, big-endian byte order.
            data.push(px.a());
            data.push(px.r());
            data.push(px.g());
            data.push(px.b());
        }
    }
    Some(ksni::Icon {
        width: tw as i32,
        height: th as i32,
        data,
    })
}
