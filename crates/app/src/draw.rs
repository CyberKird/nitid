//! A small drawing list in physical pixels. The windows lay themselves out for the monitor's scale (or a forced one)
//! and paint the list in one pass; nothing is kept between frames except measured text widths and running transitions.

use crate::theme;
use gpui::{
    App, BorderStyle, Bounds, ContentMask, Corners, Edges, Font, FontWeight, PathBuilder, PathStyle, Pixels, Point, Rgba,
    ShapedLine, StrokeOptions, TextAlign, TextRun, Window, WindowTextSystem, font, point, px, size,
};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn r(x: f32, y: f32, w: f32, h: f32) -> R {
    R { x, y, w, h }
}

impl R {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn has(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.right() && p.1 >= self.y && p.1 < self.bottom()
    }
    pub fn grow(&self, d: f32) -> R {
        r(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
}

pub fn hex(c: u32) -> Rgba {
    gpui::rgb(c)
}

pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// A value that glides to its target: linear in time, eased when read
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    value: f32,
    target: f32,
    ms: f32,
}

impl Tween {
    pub fn new(ms: f32) -> Self {
        Self { value: 0.0, target: 0.0, ms }
    }
    pub fn at(v: f32, ms: f32) -> Self {
        Self { value: v, target: v, ms }
    }
    pub fn to(&mut self, v: f32) {
        self.target = v;
    }
    pub fn jump(&mut self, v: f32) {
        self.value = v;
        self.target = v;
    }
    pub fn eased(&self) -> f32 {
        self.value * self.value * (3.0 - 2.0 * self.value)
    }
    /// Returns true while it is still moving
    pub fn step(&mut self, dt: f32) -> bool {
        if self.value == self.target {
            return false;
        }
        let d = dt / self.ms;
        self.value = if self.target > self.value { (self.value + d).min(self.target) } else { (self.value - d).max(self.target) };
        self.value != self.target
    }
}

/// Time between two frames of running transitions
#[derive(Default)]
pub struct Clock {
    last: Option<Instant>,
    /// Transitions jump to their end (pictures, tests)
    pub instant: bool,
}

impl Clock {
    pub fn tick(&mut self) -> f32 {
        let now = Instant::now();
        let dt = self.last.map_or(8.0, |l| (now - l).as_secs_f32() * 1000.0).min(34.0);
        self.last = Some(now);
        if self.instant { f32::MAX } else { dt }
    }
    /// Nothing moves any more: the next transition starts from its own first frame
    pub fn rest(&mut self) {
        self.last = None;
    }
}

/// Size (unscaled pixels) and weight of a piece of text
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Type {
    pub px: f32,
    pub weight: f32,
    /// Line height, unscaled pixels
    pub line: f32,
}

pub const fn ty(px: f32, weight: f32, line: f32) -> Type {
    Type { px, weight, line }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

enum Cmd {
    Quad { r: R, radius: f32, fill: Option<u32>, border: f32, line: u32 },
    Text { line: ShapedLine, x: f32, y: f32, h: f32 },
    Poly { pts: Vec<(f32, f32)>, width: Option<f32>, color: u32 },
    Clip(Option<R>),
}

pub type Widths = HashMap<(String, u32, u32), f32>;

pub struct Ui<'a> {
    text: Rc<WindowTextSystem>,
    /// Layout scale: 1 = 96 dpi
    pub s: f32,
    /// Physical pixels per GPUI pixel of the window
    pub sf: f32,
    widths: &'a mut Widths,
    cmds: Vec<Cmd>,
}

impl<'a> Ui<'a> {
    pub fn new(window: &Window, s: f32, widths: &'a mut Widths) -> Self {
        Self { text: window.text_system().clone(), s, sf: window.scale_factor(), widths, cmds: Vec::new() }
    }

    /// Unscaled to whole physical pixels
    pub fn p(&self, v: f32) -> f32 {
        (v * self.s).round()
    }

    /// At least one physical pixel
    pub fn hair(&self) -> f32 {
        self.s.round().max(1.0)
    }

    fn font(&self, t: Type) -> Font {
        Font { weight: FontWeight(t.weight), ..font(theme::FAMILY) }
    }

    fn shape(&self, s: &str, t: Type, color: u32) -> ShapedLine {
        let run = TextRun { len: s.len(), font: self.font(t), color: hex(color).into(), background_color: None, underline: None, strikethrough: None };
        self.text.shape_line(s.to_string().into(), px(t.px * self.s / self.sf), &[run], None)
    }

    pub fn width(&mut self, s: &str, t: Type) -> f32 {
        let key = (s.to_string(), (t.px * self.s * 100.0) as u32, t.weight as u32);
        if let Some(w) = self.widths.get(&key) {
            return *w;
        }
        let w = (f32::from(self.shape(s, t, 0).width()) * self.sf).ceil();
        self.widths.insert(key, w);
        w
    }

    pub fn line_h(&self, t: Type) -> f32 {
        self.p(t.line)
    }

    /// One line; cut with "..." when it does not fit
    pub fn text(&mut self, s: &str, t: Type, color: u32, x: f32, y: f32, w: f32, align: Align) {
        if s.is_empty() || w <= 0.0 {
            return;
        }
        let mut s = s.to_string();
        let mut full = self.width(&s, t);
        if full > w {
            while full > w && s.pop().is_some() {
                full = self.width(&format!("{}...", s.trim_end()), t);
            }
            s = format!("{}...", s.trim_end());
        }
        let x = match align {
            Align::Left => x,
            Align::Center => (x + (w - full) / 2.0).round(),
            Align::Right => x + w - full,
        };
        let line = self.shape(&s, t, color);
        let h = self.line_h(t);
        self.cmds.push(Cmd::Text { line, x, y, h });
    }

    /// Text centred in the height of a box
    pub fn text_in(&mut self, s: &str, t: Type, color: u32, b: R, align: Align) {
        let y = (b.y + (b.h - self.line_h(t)) / 2.0).round();
        self.text(s, t, color, b.x, y, b.w, align);
    }

    fn greedy(&mut self, s: &str, t: Type, w: f32) -> Vec<String> {
        let mut out = vec![String::new()];
        for word in s.split(' ') {
            let last = out.last_mut().unwrap();
            let longer = if last.is_empty() { word.to_string() } else { format!("{last} {word}") };
            if last.is_empty() || self.width(&longer, t) <= w {
                *out.last_mut().unwrap() = longer;
            } else {
                out.push(word.into());
            }
        }
        out
    }

    /// Lines of a paragraph. A last line that is only a word or two is evened out with the line above.
    pub fn wrap(&mut self, s: &str, t: Type, w: f32) -> Vec<String> {
        if s.is_empty() {
            return Vec::new();
        }
        let lines = self.greedy(s, t, w);
        if lines.len() < 2 || self.width(lines.last().unwrap(), t) > w * 0.3 {
            return lines;
        }
        let mut best = lines;
        let mut narrower = w;
        while narrower > w * 0.6 {
            narrower -= self.p(8.0).max(1.0);
            let again = self.greedy(s, t, narrower);
            if again.len() > best.len() {
                break;
            }
            let enough = self.width(again.last().unwrap(), t) > w * 0.3;
            best = again;
            if enough {
                break;
            }
        }
        best
    }

    pub fn para(&mut self, lines: &[String], t: Type, color: u32, x: f32, y: f32) {
        let h = self.line_h(t);
        for (i, l) in lines.iter().enumerate() {
            self.text(l, t, color, x, y + i as f32 * h, f32::MAX, Align::Left);
        }
    }

    pub fn fill(&mut self, r: R, radius: f32, color: u32) {
        self.cmds.push(Cmd::Quad { r, radius, fill: Some(color), border: 0.0, line: 0 });
    }

    pub fn boxed(&mut self, r: R, radius: f32, fill: Option<u32>, border: f32, line: u32) {
        self.cmds.push(Cmd::Quad { r, radius, fill, border, line });
    }

    pub fn stroke(&mut self, pts: &[(f32, f32)], width: f32, color: u32) {
        self.cmds.push(Cmd::Poly { pts: pts.to_vec(), width: Some(width), color });
    }

    /// Down chevron (open lists, the expander), or right when `turn` is 0
    pub fn chevron(&mut self, cx: f32, cy: f32, turn: f32, color: u32) {
        let a = 4.0 * self.s;
        let (sin, cos) = (turn * std::f32::consts::FRAC_PI_2).sin_cos();
        let pts = [(-a / 2.0, -a), (a / 2.0, 0.0), (-a / 2.0, a)].map(|(x, y): (f32, f32)| (cx + x * cos - y * sin, cy + x * sin + y * cos));
        self.stroke(&pts, 1.5 * self.s, color);
    }

    pub fn check(&mut self, cx: f32, cy: f32, color: u32) {
        let a = 4.5 * self.s;
        self.stroke(&[(cx - a, cy), (cx - a * 0.3, cy + a * 0.7), (cx + a, cy - a * 0.75)], 1.8 * self.s, color);
    }

    pub fn clip(&mut self, r: Option<R>) {
        self.cmds.push(Cmd::Clip(r));
    }

    pub fn finish(self) -> List {
        List { cmds: self.cmds, sf: self.sf }
    }
}

/// A finished drawing
pub struct List {
    cmds: Vec<Cmd>,
    sf: f32,
}

impl List {
    pub fn paint(&self, window: &mut Window, cx: &mut App) {
        let mut clip = None;
        for c in &self.cmds {
            if let Cmd::Clip(r) = c {
                clip = r.map(|r| ContentMask { bounds: self.bounds(r) });
                continue;
            }
            window.with_content_mask(clip.clone(), |window| self.one(c, window, cx));
        }
    }

    fn px(&self, v: f32) -> Pixels {
        px(v / self.sf)
    }

    fn at(&self, p: (f32, f32)) -> Point<Pixels> {
        point(self.px(p.0), self.px(p.1))
    }

    fn bounds(&self, r: R) -> Bounds<Pixels> {
        Bounds { origin: self.at((r.x, r.y)), size: size(self.px(r.w), self.px(r.h)) }
    }

    fn one(&self, c: &Cmd, window: &mut Window, cx: &mut App) {
        match c {
            Cmd::Quad { r, radius, fill, border, line } => {
                let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
                let back = fill.map_or(gpui::rgba(0), hex);
                window.paint_quad(gpui::quad(self.bounds(*r), Corners::all(self.px(radius)), back, Edges::all(self.px(*border)), hex(*line), BorderStyle::Solid));
            }
            Cmd::Text { line, x, y, h } => {
                let _ = line.paint(self.at((*x, *y)), self.px(*h), TextAlign::Left, None, window, cx);
            }
            Cmd::Poly { pts, width, color } => {
                let mut b = match width {
                    Some(w) => PathBuilder::stroke(px(0.0)).with_style(PathStyle::Stroke(StrokeOptions {
                        line_width: w / self.sf,
                        line_cap: gpui::LineCap::Round,
                        line_join: gpui::LineJoin::Round,
                        ..Default::default()
                    })),
                    None => PathBuilder::fill(),
                };
                for (i, p) in pts.iter().enumerate() {
                    if i == 0 { b.move_to(self.at(*p)) } else { b.line_to(self.at(*p)) }
                }
                if let Ok(path) = b.build() {
                    window.paint_path(path, hex(*color));
                }
            }
            Cmd::Clip(_) => {}
        }
    }
}
