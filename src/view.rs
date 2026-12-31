//! Layout, hit testing and drawing of a pane. A popup is a pane with one group; the manager is a pane with all of them.
//! Layout works in 96-dpi units and is pure, so it is tested without a window.
use crate::{gfx::{Color, Font, Gfx, R}, icons, store::Group};
use std::collections::HashMap;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows_numerics::Matrix3x2;

pub const ICON: f32 = 40.0;
/// Transparent border around the popup panel: room for its shadow and the gap to the taskbar.
pub const MARGIN: f32 = 12.0;
const TILE: (f32, f32) = (88.0, 90.0);
const PAD: f32 = 12.0;
const HEAD: f32 = 40.0;
const BTN: f32 = 28.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Popup,
    Manager,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Hit {
    #[default]
    None,
    Tile(usize, usize),
    Add(usize),
    /// Popup: opens the manager. Manager: menu of that group.
    More(usize),
    Head(usize),
    NewGroup,
}

pub struct Sec {
    pub head: R,
    pub tiles: Vec<R>,
    pub body: R,
    pub add: R,
    pub more: R,
    cols: usize,
}

pub struct Layout {
    pub w: f32,
    pub h: f32,
    pub secs: Vec<Sec>,
    pub new_group: Option<R>,
}

fn popup_cols(n: usize) -> usize {
    match n {
        0..=4 => n.max(2),
        5..=6 => 3,
        7..=12 => 4,
        13..=20 => 5,
        _ => 6,
    }
}

pub fn popup_width(n: usize) -> f32 {
    popup_cols(n) as f32 * TILE.0 + 2.0 * PAD
}

/// `width` matters only for the manager; a popup sizes itself.
pub fn layout(mode: Mode, width: f32, counts: &[usize]) -> Layout {
    let (w, side) = match mode {
        Mode::Popup => (popup_width(counts.first().copied().unwrap_or(0)), PAD),
        Mode::Manager => (width, 24.0),
    };
    let cols = (((w - 2.0 * side) / TILE.0) as usize).max(1);
    let mut y = if mode == Mode::Manager { 16.0 } else { 4.0 };
    let mut secs = vec![];
    for &n in counts {
        let head = R::new(side, y, w - 2.0 * side, HEAD);
        let more = R::new(w - side - BTN, y + (HEAD - BTN) / 2.0, BTN, BTN);
        let add = R::new(more.x - BTN - 2.0, more.y, BTN, BTN);
        let rows = n.div_ceil(cols).max(1);
        let body = R::new(side, y + HEAD, cols as f32 * TILE.0, rows as f32 * TILE.1);
        let tiles = (0..n).map(|i| slot_rect(&body, cols, i)).collect();
        y = body.y + body.h + if mode == Mode::Manager { 20.0 } else { PAD - 4.0 };
        secs.push(Sec { head, tiles, body, add, more, cols });
    }
    let new_group = (mode == Mode::Manager).then(|| R::new(side, y, 132.0, 34.0));
    if new_group.is_some() {
        y += 34.0 + 24.0;
    }
    Layout { w, h: y, secs, new_group }
}

fn slot_rect(body: &R, cols: usize, i: usize) -> R {
    R::new(body.x + (i % cols) as f32 * TILE.0, body.y + (i / cols) as f32 * TILE.1, TILE.0, TILE.1)
}

impl Layout {
    pub fn hit(&self, x: f32, y: f32) -> Hit {
        for (s, sec) in self.secs.iter().enumerate() {
            if sec.add.has(x, y) {
                return Hit::Add(s);
            }
            if sec.more.has(x, y) {
                return Hit::More(s);
            }
            if sec.head.has(x, y) {
                return Hit::Head(s);
            }
            if let Some(i) = sec.tiles.iter().position(|r| r.has(x, y)) {
                return Hit::Tile(s, i);
            }
        }
        if self.new_group.is_some_and(|r| r.has(x, y)) { Hit::NewGroup } else { Hit::None }
    }

    /// Where an item dragged to (x, y) belongs: nearest group, then the cell under the cursor.
    pub fn slot(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        let gap = |s: &Sec| (s.head.y - y).max(y - s.body.y - s.body.h).max(0.0);
        let (s, sec) = self.secs.iter().enumerate().min_by(|a, b| gap(a.1).total_cmp(&gap(b.1)))?;
        let col = (((x - sec.body.x) / TILE.0).max(0.0) as usize).min(sec.cols - 1);
        let row = ((y - sec.body.y) / TILE.1).max(0.0) as usize;
        Some((s, (row * sec.cols + col).min(sec.tiles.len())))
    }

    /// Arrow keys: the tile next to `from` in direction (dx, dy).
    pub fn step(&self, from: Option<usize>, dx: i32, dy: i32) -> Option<usize> {
        let sec = self.secs.first()?;
        let n = sec.tiles.len() as i32;
        let Some(i) = from else { return (n > 0).then_some(0) };
        let to = i as i32 + dx + dy * sec.cols as i32;
        Some(if (0..n).contains(&to) { to as usize } else { i })
    }
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub back: u32,
    pub ink: u32,
    pub dim: u32,
    pub accent: u32,
    pub dark: bool,
}

impl Theme {
    pub fn new(dark: bool, accent: u32) -> Theme {
        if dark {
            Theme { back: 0x26272B, ink: 0xF1F1F3, dim: 0xA4A6AE, accent, dark }
        } else {
            Theme { back: 0xF7F7F8, ink: 0x1B1C1F, dim: 0x5F626A, accent, dark }
        }
    }
    fn wash(&self, a: f32) -> Color {
        Color(if self.dark { 0xFFFFFF } else { 0 }, if self.dark { a } else { a * 0.75 })
    }
}

/// Animated state of one tile, kept by item id so it glides when its place changes.
#[derive(Clone, Copy, Default)]
pub struct Glide {
    pub x: f32,
    pub y: f32,
    pub glow: f32,
}

pub struct Scene<'a> {
    pub mode: Mode,
    pub groups: &'a [Group],
    pub layout: &'a Layout,
    pub theme: Theme,
    pub hover: Hit,
    pub pressed: bool,
    pub focus: Option<usize>,
    pub glide: &'a HashMap<String, Glide>,
    /// Dragged item and the top-left corner it is drawn at.
    pub drag: Option<(&'a str, f32, f32)>,
    pub scroll: f32,
    pub view_h: f32,
    pub icons: &'a HashMap<String, Option<ID2D1Bitmap1>>,
    /// Ids of items with an open window.
    pub running: &'a HashMap<String, isize>,
    /// The group a drag from outside would land in.
    pub drop: Option<usize>,
}

const TILE_COLORS: [u32; 8] = [0x3E6FB0, 0x2F8472, 0x9A5B2E, 0x7A57A8, 0xA8455F, 0x55752F, 0x3A7F9C, 0x8A6A1F];

fn initials(name: &str) -> String {
    let mut words = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let first = words.next().and_then(|w| w.chars().next()).unwrap_or('?');
    first.to_uppercase().chain(words.next().and_then(|w| w.chars().next()).into_iter().flat_map(char::to_uppercase)).collect()
}

pub fn draw_icon(g: &Gfx, icon: Option<&ID2D1Bitmap1>, name: &str, r: R) {
    match icon {
        Some(b) => g.image(b, r, 1.0),
        None => {
            let c = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) as usize % TILE_COLORS.len();
            let inner = r.grow(-r.w * 0.05);
            g.fill(inner, r.w * 0.2, Color(TILE_COLORS[c], 1.0));
            g.text(&initials(name), Font::Letters(r.w * 0.4), inner, Color(0xFFFFFF, 0.96));
        }
    }
}

/// Taskbar picture of a group: its own icon, or its first four items on a plate.
pub fn draw_group_icon(g: &Gfx, group: &Group, own: Option<&ID2D1Bitmap1>, icons: &HashMap<String, Option<ID2D1Bitmap1>>, px: f32) {
    if let Some(b) = own {
        return g.image(b, R::new(0.0, 0.0, px, px), 1.0);
    }
    g.fill(R::new(0.0, 0.0, px, px), px * 0.2, Color(0x5C6373, 1.0));
    let (pad, gap) = ((px * 0.09).round(), (px * 0.05).round().max(1.0));
    let cell = (px - 2.0 * pad - gap) / 2.0;
    for (i, item) in group.items.iter().take(4).enumerate() {
        let r = R::new(pad + (i % 2) as f32 * (cell + gap), pad + (i / 2) as f32 * (cell + gap), cell, cell);
        draw_icon(g, find(icons, item), &item.name, r);
    }
}

fn find<'a>(icons: &'a HashMap<String, Option<ID2D1Bitmap1>>, item: &crate::store::Item) -> Option<&'a ID2D1Bitmap1> {
    icons.get(&icons::source(item)?)?.as_ref()
}

pub fn draw(g: &Gfx, s: &Scene) {
    let t = &s.theme;
    match s.mode {
        Mode::Popup => {
            let panel = R::new(MARGIN, MARGIN, s.layout.w, s.view_h);
            for i in (1..=MARGIN as i32).rev() {
                let d = i as f32;
                g.fill(R::new(panel.x - d, panel.y - d + 2.0, panel.w + 2.0 * d, panel.h + 2.0 * d - 2.0), 12.0 + d, Color(0, 0.022));
            }
            g.fill(panel, 12.0, Color(t.back, 1.0));
            g.stroke(panel, 12.0, t.wash(0.11), 1.0);
            let old = g.transform(Matrix3x2::translation(MARGIN, MARGIN));
            g.clip(R::new(1.0, 1.0, s.layout.w - 2.0, s.view_h - 2.0));
            draw_body(g, s);
            g.unclip();
            unsafe { g.ctx.SetTransform(&old) };
        }
        Mode::Manager => {
            g.fill(R::new(-1.0, -1.0, s.layout.w + 2.0, s.view_h + 2.0), 0.0, Color(t.back, 1.0));
            draw_body(g, s);
        }
    }
    let range = s.layout.h - s.view_h;
    if range > 0.5 {
        let (h, top) = (s.view_h * s.view_h / s.layout.h, if s.mode == Mode::Popup { MARGIN } else { 0.0 });
        let y = top + (s.view_h - h) * s.scroll / range;
        g.fill(R::new(top + s.layout.w - 6.0, y + 2.0, 3.0, h - 4.0), 1.5, t.wash(0.3));
    }
}

fn draw_body(g: &Gfx, s: &Scene) {
    let t = &s.theme;
    let old = g.transform(Matrix3x2::translation(0.0, -s.scroll));
    for (i, (group, sec)) in s.groups.iter().zip(&s.layout.secs).enumerate() {
        let name = R::new(sec.head.x + 8.0, sec.head.y, sec.add.x - sec.head.x - 12.0, sec.head.h);
        g.text(&group.name, Font::Title, name, Color(t.ink, 1.0));
        if s.drop == Some(i) {
            let area = R::new(sec.head.x, sec.head.y, sec.head.w, sec.body.y + sec.body.h - sec.head.y);
            g.fill(area, 8.0, t.wash(0.05));
            g.stroke(area, 8.0, t.wash(0.25), 1.5);
        }
        let more = if s.mode == Mode::Popup { "\u{E8A9}" } else { "\u{E712}" };
        for (r, hit, glyph) in [(sec.add, Hit::Add(i), "\u{E710}"), (sec.more, Hit::More(i), more)] {
            if s.hover == hit {
                g.fill(r, 6.0, t.wash(0.1));
            }
            g.text(glyph, Font::Glyph, r, Color(if s.hover == hit { t.ink } else { t.dim }, 1.0));
        }
        if group.items.is_empty() {
            let r = R::new(sec.body.x + 8.0, sec.body.y, sec.body.w - 16.0, sec.body.h - 12.0);
            g.text("Trống. Bấm + để thêm.", Font::Hint, r, Color(t.dim, 1.0));
        }
        for (j, (item, r)) in group.items.iter().zip(&sec.tiles).enumerate() {
            if s.drag.is_some_and(|d| d.0 == item.id) {
                g.fill(r.grow(-2.0), 8.0, t.wash(0.05));
                continue;
            }
            let a = s.glide.get(&item.id).copied().unwrap_or(Glide { x: r.x, y: r.y, glow: 0.0 });
            let r = R::new(a.x, a.y, r.w, r.h);
            if a.glow > 0.0 {
                g.fill(r.grow(-2.0), 8.0, t.wash(0.09 * a.glow));
            }
            if s.focus == Some(j) && s.mode == Mode::Popup {
                g.stroke(r.grow(-2.0), 8.0, Color(t.ink, 0.75), 2.0);
            }
            let down = s.pressed && s.hover == Hit::Tile(i, j);
            draw_tile(g, s, item, r, if down { 0.92 } else { 1.0 });
        }
    }
    if let Some(r) = s.layout.new_group {
        g.fill(r, 6.0, t.wash(if s.hover == Hit::NewGroup { 0.13 } else { 0.08 }));
        g.text("\u{E710}", Font::Glyph, R::new(r.x + 8.0, r.y, 20.0, r.h), Color(t.ink, 1.0));
        g.text("Cụm mới", Font::Title, R::new(r.x + 36.0, r.y, r.w - 40.0, r.h), Color(t.ink, 1.0));
    }
    if let Some((id, x, y)) = s.drag
        && let Some(item) = s.groups.iter().flat_map(|g| &g.items).find(|i| i.id == id)
    {
        let r = R::new(x, y, TILE.0, TILE.1);
        for d in 1..6 {
            g.fill(r.grow(d as f32 - 2.0), 10.0, Color(0, 0.05));
        }
        g.fill(r.grow(-2.0), 8.0, Color(if t.dark { 0x3A3C42 } else { 0xFFFFFF }, 0.97));
        draw_tile(g, s, item, r, 1.0);
    }
    unsafe { g.ctx.SetTransform(&old) };
}

/// The accent colour, kept readable on the panel however dark or light the user picked it.
fn t_accent(t: &Theme) -> Color {
    let ch = |s: u32| ((t.accent >> s) & 255) as f32;
    let luma = 0.3 * ch(16) + 0.59 * ch(8) + 0.11 * ch(0);
    let (goal, k) = if t.dark { (255.0, ((130.0 - luma) / 255.0).clamp(0.0, 0.6)) } else { (0.0, ((luma - 140.0) / 255.0).clamp(0.0, 0.6)) };
    let mix = |s: u32| ((ch(s) + (goal - ch(s)) * k) as u32) << s;
    Color(mix(16) | mix(8) | mix(0), 1.0)
}

fn draw_tile(g: &Gfx, s: &Scene, item: &crate::store::Item, r: R, scale: f32) {
    let size = ICON * scale;
    let icon = R::new(r.x + (r.w - size) / 2.0, r.y + 10.0 + (ICON - size) / 2.0, size, size);
    draw_icon(g, find(s.icons, item), &item.name, icon);
    if s.running.contains_key(&item.id) {
        g.fill(R::new(r.x + r.w / 2.0 - 8.0, r.y + 4.0, 16.0, 3.0), 1.5, t_accent(&s.theme));
    }
    g.text(&item.name, Font::Label, R::new(r.x + 5.0, r.y + 53.0, r.w - 10.0, 33.0), Color(s.theme.ink, 1.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tile_is_hit_at_its_centre_and_maps_back_to_its_slot() {
        for (mode, counts) in [(Mode::Popup, vec![7]), (Mode::Manager, vec![3, 0, 11])] {
            let l = layout(mode, 620.0, &counts);
            for (s, sec) in l.secs.iter().enumerate() {
                assert_eq!(sec.tiles.len(), counts[s]);
                for (i, r) in sec.tiles.iter().enumerate() {
                    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                    assert!(x < l.w && y < l.h);
                    assert_eq!((l.hit(x, y), l.slot(x, y)), (Hit::Tile(s, i), Some((s, i))));
                }
            }
        }
    }

    #[test]
    fn dropping_past_the_end_or_outside_lands_in_the_nearest_group() {
        let l = layout(Mode::Manager, 620.0, &[3, 0]);
        assert_eq!(l.slot(600.0, l.secs[0].body.y + 5.0), Some((0, 3)));
        assert_eq!(l.slot(-50.0, l.secs[1].body.y + 5.0), Some((1, 0)));
        assert_eq!(l.slot(30.0, 9999.0), Some((1, 0)));
        assert_eq!(layout(Mode::Manager, 620.0, &[]).slot(1.0, 1.0), None);
    }

    #[test]
    fn arrows_stay_inside() {
        let l = layout(Mode::Popup, 0.0, &[7]); // 4 columns
        assert_eq!(l.step(None, 1, 0), Some(0));
        assert_eq!(l.step(Some(1), 0, 1), Some(5));
        assert_eq!(l.step(Some(3), 0, 1), Some(3));
        assert_eq!(l.step(Some(0), -1, 0), Some(0));
        assert_eq!(layout(Mode::Popup, 0.0, &[0]).step(None, 1, 0), None);
    }

    #[test]
    fn initials_come_from_the_first_two_words() {
        assert_eq!((initials("genshin helper"), initials("đọc"), initials("--")), ("GH".into(), "Đ".into(), "?".into()));
    }
}
