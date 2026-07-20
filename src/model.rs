//! The eSheep "model": the sprite sheet plus the animation graph parsed from
//! `animations.xml`. This is *data* reused from Adrianotiger/desktopPet — the code
//! that interprets it here is our own. See README licensing section.
//!
//! The animation graph is a weighted-random state machine: each animation plays a
//! sequence of tiles while interpolating a movement vector, then rolls a weighted
//! `next` transition. Some transitions are gated on the environment (`only=window`,
//! `taskbar`, `vertical`, …); `border`/`gravity` provide override transitions for
//! hitting a screen edge or having nothing solid underneath.

use crate::rng::Rng;
use anyhow::{Context as _, Result, anyhow};
use std::collections::HashMap;

pub const SHEET_PNG: &[u8] = include_bytes!("../assets/esheep/sheep.png");
pub const ANIMATIONS_XML: &str = include_str!("../assets/esheep/animations.xml");

// ---------------------------------------------------------------------------
// Environment conditions (`only=` attribute)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    /// Always eligible.
    None,
    /// Standing on the top edge of a tracked window.
    Window,
    /// On the taskbar / bottom panel (we approximate with the work-area floor).
    Taskbar,
    /// Against a vertical screen border (left/right).
    Vertical,
    /// On a horizontal surface / floor.
    Horizontal,
}

impl Condition {
    fn parse(s: &str) -> Condition {
        match s.trim() {
            "window" => Condition::Window,
            "taskbar" => Condition::Taskbar,
            "vertical" => Condition::Vertical,
            // "horizontal+" and friends
            s if s.starts_with("horizontal") => Condition::Horizontal,
            _ => Condition::None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Transition {
    pub probability: u32,
    pub only: Condition,
    pub target: u32,
}

/// Weighted-random pick among transitions whose condition passes `eligible`.
/// Returns the chosen target animation id, if any.
pub fn pick(
    transitions: &[Transition],
    rng: &mut Rng,
    mut eligible: impl FnMut(Condition) -> bool,
) -> Option<u32> {
    let total: u32 = transitions
        .iter()
        .filter(|t| eligible(t.only))
        .map(|t| t.probability)
        .sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.below(total);
    for t in transitions.iter().filter(|t| eligible(t.only)) {
        if roll < t.probability {
            return Some(t.target);
        }
        roll -= t.probability;
    }
    None
}

// ---------------------------------------------------------------------------
// Expression evaluator (position/velocity fields can be arithmetic strings)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub enum VarId {
    ScreenW,
    ScreenH,
    AreaW,
    AreaH,
    ImageW,
    ImageH,
    ImageX,
    ImageY,
    Random,
    RandS,
}

/// Values the expression variables resolve to for a single evaluation.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vars {
    pub screen_w: f32,
    pub screen_h: f32,
    pub area_w: f32,
    pub area_h: f32,
    pub image_w: f32,
    pub image_h: f32,
    pub image_x: f32,
    pub image_y: f32,
    /// Sampled once per use, in `[0, 100)`.
    pub random: f32,
    /// Stable for one spawned pet, matching the original eSheep engine's `randS`.
    pub rand_s: f32,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Num(f32),
    Var(VarId),
    Neg(Box<Expr>),
    Add(Box<Expr>, Box<Expr>),
    Sub(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
    Div(Box<Expr>, Box<Expr>),
}

impl Expr {
    pub fn eval(&self, v: &Vars) -> f32 {
        match self {
            Expr::Num(n) => *n,
            Expr::Var(id) => match id {
                VarId::ScreenW => v.screen_w,
                VarId::ScreenH => v.screen_h,
                VarId::AreaW => v.area_w,
                VarId::AreaH => v.area_h,
                VarId::ImageW => v.image_w,
                VarId::ImageH => v.image_h,
                VarId::ImageX => v.image_x,
                VarId::ImageY => v.image_y,
                VarId::Random => v.random,
                VarId::RandS => v.rand_s,
            },
            Expr::Neg(a) => -a.eval(v),
            Expr::Add(a, b) => a.eval(v) + b.eval(v),
            Expr::Sub(a, b) => a.eval(v) - b.eval(v),
            Expr::Mul(a, b) => a.eval(v) * b.eval(v),
            Expr::Div(a, b) => {
                let d = b.eval(v);
                if d == 0.0 { 0.0 } else { a.eval(v) / d }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f32),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
}

fn tokenize(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let bytes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            ' ' | '\t' | '\n' | '\r' => i += 1,
            '+' => {
                out.push(Tok::Plus);
                i += 1;
            }
            '-' => {
                out.push(Tok::Minus);
                i += 1;
            }
            '*' => {
                out.push(Tok::Star);
                i += 1;
            }
            '/' => {
                out.push(Tok::Slash);
                i += 1;
            }
            '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            c if c.is_ascii_digit() || c == '.' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == '.') {
                    i += 1;
                }
                let num: String = bytes[start..i].iter().collect();
                out.push(Tok::Num(num.parse().unwrap_or(0.0)));
            }
            c if c.is_ascii_alphabetic() => {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                    i += 1;
                }
                out.push(Tok::Ident(bytes[start..i].iter().collect()));
            }
            _ => i += 1, // ignore anything unexpected
        }
    }
    out
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn bump(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }
    // expr := term (('+'|'-') term)*
    fn expr(&mut self) -> Expr {
        let mut lhs = self.term();
        while let Some(op) = self.peek() {
            match op {
                Tok::Plus => {
                    self.bump();
                    lhs = Expr::Add(Box::new(lhs), Box::new(self.term()));
                }
                Tok::Minus => {
                    self.bump();
                    lhs = Expr::Sub(Box::new(lhs), Box::new(self.term()));
                }
                _ => break,
            }
        }
        lhs
    }
    // term := factor (('*'|'/') factor)*
    fn term(&mut self) -> Expr {
        let mut lhs = self.factor();
        while let Some(op) = self.peek() {
            match op {
                Tok::Star => {
                    self.bump();
                    lhs = Expr::Mul(Box::new(lhs), Box::new(self.factor()));
                }
                Tok::Slash => {
                    self.bump();
                    lhs = Expr::Div(Box::new(lhs), Box::new(self.factor()));
                }
                _ => break,
            }
        }
        lhs
    }
    // factor := '-' factor | '(' expr ')' | Num | Ident
    fn factor(&mut self) -> Expr {
        match self.bump() {
            Some(Tok::Minus) => Expr::Neg(Box::new(self.factor())),
            Some(Tok::LParen) => {
                let e = self.expr();
                if self.peek() == Some(&Tok::RParen) {
                    self.bump();
                }
                e
            }
            Some(Tok::Num(n)) => Expr::Num(n),
            Some(Tok::Ident(name)) => match ident_var(&name) {
                Some(v) => Expr::Var(v),
                None => {
                    log::warn!("unknown expression variable `{name}`, treating as 0");
                    Expr::Num(0.0)
                }
            },
            _ => Expr::Num(0.0),
        }
    }
}

fn ident_var(name: &str) -> Option<VarId> {
    Some(match name {
        "screenW" => VarId::ScreenW,
        "screenH" => VarId::ScreenH,
        "areaW" => VarId::AreaW,
        "areaH" => VarId::AreaH,
        "imageW" => VarId::ImageW,
        "imageH" => VarId::ImageH,
        "imageX" => VarId::ImageX,
        "imageY" => VarId::ImageY,
        "random" => VarId::Random,
        "randS" => VarId::RandS,
        _ => return None,
    })
}

fn parse_expr(s: &str) -> Expr {
    let toks = tokenize(s);
    if toks.is_empty() {
        return Expr::Num(0.0);
    }
    Parser { toks, pos: 0 }.expr()
}

// ---------------------------------------------------------------------------
// Animation data
// ---------------------------------------------------------------------------

/// One end of an animation's interpolated movement. `vx`/`vy` are per-step
/// velocity; the engine lerps start→end across the sequence.
#[derive(Clone, Debug)]
pub struct MovePoint {
    pub vx: Expr,
    pub vy: Expr,
    pub interval_ms: f32,
    pub offset_y: Expr,
    pub opacity: f32,
}

impl Default for MovePoint {
    fn default() -> Self {
        MovePoint {
            vx: Expr::Num(0.0),
            vy: Expr::Num(0.0),
            interval_ms: 100.0,
            offset_y: Expr::Num(0.0),
            opacity: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Mirror the sprite horizontally (flip walking direction).
    Flip,
}

#[derive(Clone, Debug)]
pub struct Sequence {
    /// Number of times to play the frame list before taking a `next`. The model
    /// uses 0 for a single pass; positive values are clamped to at least one.
    pub repeat: Expr,
    /// Frame index within the list to loop back to after the first pass.
    pub repeat_from: u32,
    pub frames: Vec<u32>,
    pub actions: Vec<Action>,
    pub next: Vec<Transition>,
}

#[derive(Clone, Debug)]
pub struct Animation {
    pub id: u32,
    pub name: String,
    pub start: MovePoint,
    pub end: MovePoint,
    pub sequence: Sequence,
    /// Transitions when hitting a screen border.
    pub border: Vec<Transition>,
    /// Transitions when nothing solid is underneath (should fall).
    pub gravity: Vec<Transition>,
}

#[derive(Clone, Debug)]
pub struct Spawn {
    pub probability: u32,
    pub x: Expr,
    pub y: Expr,
    /// Animation id to begin in.
    pub start_anim: u32,
}

/// A secondary sprite an animation can spawn (the "clone/black-sheep" gags).
#[derive(Clone, Debug)]
pub struct Child {
    pub animation_id: u32,
    pub x: Expr,
    pub y: Expr,
    pub next: u32,
}

pub struct Model {
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub animations: HashMap<u32, Animation>,
    pub spawns: Vec<Spawn>,
    pub childs: Vec<Child>,
}

impl Model {
    /// UV rect (0..1) of a tile index within the sprite sheet.
    pub fn tile_uv(&self, index: u32) -> egui::Rect {
        let col = index % self.tiles_x;
        let row = (index / self.tiles_x).min(self.tiles_y.saturating_sub(1));
        let tw = 1.0 / self.tiles_x as f32;
        let th = 1.0 / self.tiles_y as f32;
        egui::Rect::from_min_size(
            egui::pos2(col as f32 * tw, row as f32 * th),
            egui::vec2(tw, th),
        )
    }

    /// Pick a weighted-random spawn.
    pub fn pick_spawn(&self, rng: &mut Rng) -> Option<&Spawn> {
        let total: u32 = self.spawns.iter().map(|s| s.probability).sum();
        if total == 0 {
            return self.spawns.first();
        }
        let mut roll = rng.below(total);
        for s in &self.spawns {
            if roll < s.probability {
                return Some(s);
            }
            roll -= s.probability;
        }
        self.spawns.first()
    }
}

// ---------------------------------------------------------------------------
// XML parsing (roxmltree; matches on local tag names to ignore the default ns)
// ---------------------------------------------------------------------------

use roxmltree::Node;

fn child<'a, 'input>(n: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
}

fn child_text(n: Node, name: &str) -> Option<String> {
    child(n, name)
        .and_then(|c| c.text())
        .map(|s| s.trim().to_string())
}

fn child_expr(n: Node, name: &str) -> Expr {
    child_text(n, name)
        .map(|s| parse_expr(&s))
        .unwrap_or(Expr::Num(0.0))
}

fn child_num(n: Node, name: &str, default: f32) -> f32 {
    child_text(n, name)
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn parse_move(n: Node) -> MovePoint {
    MovePoint {
        vx: child_expr(n, "x"),
        vy: child_expr(n, "y"),
        interval_ms: child_num(n, "interval", 100.0),
        offset_y: child_expr(n, "offsety"),
        opacity: child_num(n, "opacity", 1.0),
    }
}

fn parse_transition(n: Node) -> Transition {
    Transition {
        probability: n
            .attribute("probability")
            .and_then(|s| s.parse().ok())
            .unwrap_or(100),
        only: n
            .attribute("only")
            .map(Condition::parse)
            .unwrap_or(Condition::None),
        target: n.text().and_then(|s| s.trim().parse().ok()).unwrap_or(0),
    }
}

fn parse_transitions(n: Option<Node>) -> Vec<Transition> {
    let Some(n) = n else { return Vec::new() };
    n.children()
        .filter(|c| c.is_element() && c.tag_name().name() == "next")
        .map(parse_transition)
        .collect()
}

fn parse_sequence(n: Node) -> Sequence {
    let mut frames = Vec::new();
    let mut actions = Vec::new();
    let mut next = Vec::new();
    for c in n.children().filter(|c| c.is_element()) {
        match c.tag_name().name() {
            "frame" => {
                if let Some(f) = c.text().and_then(|s| s.trim().parse().ok()) {
                    frames.push(f);
                }
            }
            "action" => {
                if c.text().map(|s| s.trim()) == Some("flip") {
                    actions.push(Action::Flip);
                }
            }
            "next" => next.push(parse_transition(c)),
            _ => {}
        }
    }
    Sequence {
        repeat: n
            .attribute("repeat")
            .map(parse_expr)
            .unwrap_or(Expr::Num(0.0)),
        repeat_from: n
            .attribute("repeatfrom")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        frames,
        actions,
        next,
    }
}

fn parse_animation(n: Node) -> Option<Animation> {
    let id: u32 = n.attribute("id")?.parse().ok()?;
    let name = child_text(n, "name").unwrap_or_default();
    let start = child(n, "start").map(parse_move).unwrap_or_default();
    let end = child(n, "end").map(parse_move).unwrap_or_default();
    let sequence = child(n, "sequence")
        .map(parse_sequence)
        .unwrap_or(Sequence {
            repeat: Expr::Num(0.0),
            repeat_from: 0,
            frames: vec![0],
            actions: vec![],
            next: vec![],
        });
    let border = parse_transitions(child(n, "border"));
    let gravity = parse_transitions(child(n, "gravity"));
    Some(Animation {
        id,
        name,
        start,
        end,
        sequence,
        border,
        gravity,
    })
}

impl Model {
    pub fn load() -> Result<Model> {
        let doc = roxmltree::Document::parse(ANIMATIONS_XML).context("parsing animations.xml")?;
        let root = doc.root_element();

        let image = root
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "image")
            .ok_or_else(|| anyhow!("no <image> element"))?;
        let tiles_x = child_num(image, "tilesx", 1.0) as u32;
        let tiles_y = child_num(image, "tilesy", 1.0) as u32;

        let mut animations = HashMap::new();
        for n in root
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "animation")
        {
            if let Some(a) = parse_animation(n) {
                animations.insert(a.id, a);
            }
        }
        if animations.is_empty() {
            return Err(anyhow!("no <animation> elements parsed"));
        }

        let spawns: Vec<Spawn> = root
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "spawns")
            .map(|s| {
                s.children()
                    .filter(|c| c.is_element() && c.tag_name().name() == "spawn")
                    .map(|c| Spawn {
                        probability: c
                            .attribute("probability")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(1),
                        x: child_expr(c, "x"),
                        y: child_expr(c, "y"),
                        start_anim: child_text(c, "next")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(1),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let childs: Vec<Child> = root
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "childs")
            .map(|s| {
                s.children()
                    .filter(|c| c.is_element() && c.tag_name().name() == "child")
                    .map(|c| Child {
                        animation_id: c
                            .attribute("animationid")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0),
                        x: child_expr(c, "x"),
                        y: child_expr(c, "y"),
                        next: child_text(c, "next")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default();

        log::info!(
            "Loaded eSheep model: {} animations, {} spawns, {} child rules, {}x{} tiles",
            animations.len(),
            spawns.len(),
            childs.len(),
            tiles_x,
            tiles_y
        );

        Ok(Model {
            tiles_x,
            tiles_y,
            animations,
            spawns,
            childs,
        })
    }

    /// Decode the sprite sheet to unmultiplied RGBA, applying the magenta color-key
    /// (the original art uses magenta as the transparent background).
    pub fn decode_sheet() -> Result<(Vec<u8>, [usize; 2])> {
        let img = image::load_from_memory(SHEET_PNG).context("decoding sheep.png")?;
        let mut rgba = img.to_rgba8();
        for px in rgba.pixels_mut() {
            let [r, g, b, _a] = px.0;
            if r > 240 && g < 16 && b > 240 {
                px.0[3] = 0; // magenta -> transparent
            }
        }
        let (w, h) = rgba.dimensions();
        Ok((rgba.into_raw(), [w as usize, h as usize]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_repeat_accepts_model_expressions() {
        let model = Model::load().unwrap();
        let vars = Vars {
            area_h: 800.0,
            image_h: 40.0,
            rand_s: 60.0,
            ..Vars::default()
        };
        let repeat = model.animations[&21].sequence.repeat.eval(&vars);

        assert_eq!(repeat, 246.0);
    }
}
