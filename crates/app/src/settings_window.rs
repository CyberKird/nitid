//! Settings window (F2). Every change applies immediately and is saved by the controller. It is built once, hidden, shortly
//! after start; closing it only hides it, so F2 shows it at once with the current values. It lays itself out for the
//! monitor's scale, and draws only when something changed.

use crate::app::Ctl;
use crate::draw::*;
use crate::model::*;
use crate::{theme, win};
use gpui::{
    Context, CursorStyle, Entity, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Render, ScrollDelta, ScrollEvent, Styled as _,
    Window, canvas, div, img, px,
};
use nitid_engine::Settings;
use std::sync::Arc;
use std::time::Duration;

/// Something the mouse or the keyboard can act on
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// The whole row of a switch, a dropdown, a slider, or the "Advanced" row
    Row(usize),
    ScrollBar,
    Close,
}

struct Line {
    row: Row,
    section: usize,
    opts: Options,
    on: Tween,
    hot: Tween,
    down: Tween,
    /// Where the control was drawn last (dropdown list anchor, slider track)
    at: R,
    /// Where the whole row was, also when it is scrolled out of view
    place: R,
}

pub struct SettingsView {
    ctl: Entity<Ctl>,
    /// Fixed scale for pictures; else the monitor's
    forced: Option<f32>,
    pub hwnd: isize,
    heads: Vec<&'static str>,
    lines: Vec<Line>,
    world: World,
    seen: Option<(Settings, World)>,
    pub advanced: bool,
    hits: Vec<(R, Target)>,
    pub hover: Option<Target>,
    pub pressed: Option<Target>,
    pub focus: Option<Target>,
    /// Focus rings show once the keyboard was used, like everywhere in Windows
    pub cues: bool,
    pub list_open: Option<usize>,
    close_hot: Tween,
    close_down: Tween,
    pub clock: Clock,
    widths: Widths,
    scroll: f32,
    grab: f32,
    /// Scrolled part of the window and the height of what is in it
    view: R,
    content: f32,
    handle: FocusHandle,
    /// How often it was drawn (self-test: nothing redraws at rest)
    pub drawn: u32,
}

impl SettingsView {
    pub fn new(ctl: Entity<Ctl>, forced: Option<f32>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let c = ctl.read(cx);
        let advanced = advanced_in_use(&c.cfg);
        let mut heads = Vec::new();
        let mut lines = Vec::new();
        for (i, s) in sections(c.gpu.as_ref()).into_iter().enumerate() {
            heads.push(s.title);
            lines.extend(s.rows.into_iter().map(|row| Line {
                row,
                section: i,
                opts: Options::default(),
                on: Tween::new(120.0),
                hot: Tween::new(110.0),
                down: Tween::new(60.0),
                at: R::default(),
                place: R::default(),
            }));
        }
        let handle = cx.focus_handle();
        handle.focus(window, cx);
        cx.observe(&ctl, |this, _, cx| this.sync(cx)).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && !win::offscreen() {
                this.close_list(cx);
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_bounds(window, |this, window, cx| {
            this.close_list(cx);
            this.rescaled(window, cx);
        })
        .detach();
        let mut this = Self {
            ctl,
            forced,
            hwnd: win::hwnd_of(window),
            heads,
            lines,
            world: World::default(),
            seen: None,
            advanced,
            hits: Vec::new(),
            hover: None,
            pressed: None,
            focus: None,
            cues: false,
            list_open: None,
            close_hot: Tween::new(120.0),
            close_down: Tween::new(60.0),
            clock: Clock::default(),
            widths: Widths::new(),
            scroll: 0.0,
            grab: 0.0,
            view: R::default(),
            content: 0.0,
            handle,
            drawn: 0,
        };
        this.sync(cx);
        // the first picture shows the state, it does not animate into it
        for l in &mut this.lines {
            l.on.step(f32::MAX);
        }
        this
    }

    pub fn scale(&self, window: &Window) -> f32 {
        self.forced.unwrap_or(window.scale_factor())
    }

    fn cfg<'a>(&self, cx: &'a Context<Self>) -> &'a Settings {
        &self.ctl.read(cx).cfg
    }

    /// Takes over settings, devices and audio names. Does nothing, and draws nothing, when they are what they were.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let world = self.ctl.read(cx).world();
        let cfg = self.cfg(cx).clone();
        if self.seen.as_ref().is_some_and(|(s, w)| *s == cfg && *w == world) {
            return;
        }
        for l in &mut self.lines {
            match l.row.ed {
                Ed::Switch(s) => l.on.to(s.get(&cfg) as u8 as f32),
                Ed::Pick(p) => l.opts = p.options(&cfg, &world),
                _ => {}
            }
        }
        self.world = world.clone();
        self.seen = Some((cfg, world));
        cx.notify();
    }

    fn change(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings, &World) -> Option<Effect>) {
        let world = self.world.clone();
        self.ctl.update(cx, |c, cx| {
            if let Some(e) = f(&mut c.cfg, &world) {
                c.apply(e, cx);
            }
        });
    }

    fn choose(&mut self, row: usize, i: usize, cx: &mut Context<Self>) {
        let l = &self.lines[row];
        if let Ed::Pick(p) = l.row.ed
            && l.opts.enabled
            && l.opts.sel != Some(i)
        {
            self.change(cx, |s, w| p.set(i, s, w));
        }
    }

    fn set_dial(&mut self, row: usize, v: i32, cx: &mut Context<Self>) {
        if let Ed::Dial(d) = self.lines[row].row.ed
            && d.get(self.cfg(cx)) != v
        {
            self.change(cx, |s, _| {
                d.set(s, v);
                Some(Effect::default())
            });
        }
    }

    pub fn act(&mut self, t: Target, window: &mut Window, cx: &mut Context<Self>) {
        match t {
            Target::Row(i) => match self.lines[i].row.ed {
                Ed::Switch(sw) => self.change(cx, |s, _| {
                    let on = !sw.get(s);
                    Some(sw.set(s, on))
                }),
                Ed::Expander => {
                    self.advanced = !self.advanced;
                    self.hover = None;
                    self.refit(window, cx);
                    cx.notify();
                }
                Ed::Pick(_) => self.open_list(i, window, cx),
                Ed::Dial(_) => {}
            },
            Target::Close => self.hide(cx),
            Target::ScrollBar => {}
        }
    }

    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.close_list(cx);
        self.hover = None;
        self.pressed = None;
        self.ctl.update(cx, |c, cx| c.hide_settings(cx));
    }

    // ---- the open list of a dropdown

    pub fn open_list(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let l = &self.lines[row];
        if !l.opts.enabled || l.opts.list.is_empty() {
            return;
        }
        let (ox, oy) = win::client_origin(self.hwnd);
        let anchor = win::Rc { x: ox + l.at.x as i32, y: oy + l.at.y as i32, w: l.at.w as i32, h: l.at.h as i32 };
        let (opts, scale, owner) = (l.opts.clone(), self.scale(window), self.hwnd);
        self.list_open = Some(row);
        let this = cx.entity().downgrade();
        self.ctl.update(cx, |c, cx| c.open_list(opts, anchor, scale, owner, row, this, cx));
        cx.notify();
    }

    pub fn close_list(&mut self, cx: &mut Context<Self>) {
        if self.list_open.take().is_some() {
            self.ctl.update(cx, |c, cx| c.close_list(cx));
            cx.notify();
        }
    }

    pub fn picked(&mut self, row: usize, i: usize, cx: &mut Context<Self>) {
        self.close_list(cx);
        self.choose(row, i, cx);
    }

    // ---- size and place

    /// Sizes the window for its content; it fits the screen and scrolls if it must
    pub fn refit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.scale(window);
        let (w, h) = self.natural(window, cx);
        let hwnd = self.hwnd;
        cx.spawn(async move |_, _| {
            if let Some((w, h)) = Self::fitted(hwnd, w, h, s)
                && let Some(b) = win::bounds(hwnd)
            {
                win::place(hwnd, win::Rc { w, h, ..b });
            }
        })
        .detach();
    }

    /// Window size for a content size, limited to the monitor
    pub fn fitted(hwnd: isize, w: f32, h: f32, s: f32) -> Option<(i32, i32)> {
        let b = win::bounds(hwnd)?;
        let (wa, _) = win::screen_at(b.x + b.w / 2, b.y + b.h / 2);
        let (ow, oh) = win::outer_size(hwnd, w.ceil() as i32, h.ceil() as i32);
        Some((ow.min(wa.w), oh.min(wa.h - (24.0 * s) as i32)))
    }

    fn rescaled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let (w, _) = self.natural(window, cx);
        let now = window.viewport_size();
        let sf = window.scale_factor();
        // a monitor with another scale: the size has to follow
        if (f32::from(now.width) * sf - w).abs() > 2.0 && self.forced.is_none() && win::visible(self.hwnd) {
            self.refit(window, cx);
        }
    }

    /// The size the whole content needs, in physical pixels
    pub fn natural(&mut self, window: &Window, cx: &mut Context<Self>) -> (f32, f32) {
        let cfg = self.cfg(cx).clone();
        let mut widths = std::mem::take(&mut self.widths);
        let mut ui = Ui::new(window, self.scale(window), &mut widths);
        let kept = std::mem::take(&mut self.hits);
        let at: Vec<(R, R)> = self.lines.iter().map(|l| (l.at, l.place)).collect();
        let size = self.page(&mut ui, 0.0, &cfg);
        let foot = ui.p(FOOT);
        for (l, a) in self.lines.iter_mut().zip(at) {
            (l.at, l.place) = a;
        }
        self.hits = kept;
        self.widths = widths;
        (size.0, size.1 + foot)
    }

    // ---- mouse and keyboard

    fn at(&self, p: gpui::Point<gpui::Pixels>, window: &Window) -> (f32, f32) {
        let sf = window.scale_factor();
        (f32::from(p.x) * sf, f32::from(p.y) * sf)
    }

    fn hit(&self, p: (f32, f32)) -> Option<Target> {
        self.hits.iter().rev().find(|(r, _)| r.has(p)).map(|h| h.1)
    }

    /// Where a target is on screen now, in client pixels
    #[cfg(feature = "fake-engine")]
    pub fn rect_of(&self, t: Target) -> Option<R> {
        self.hits.iter().find(|h| h.1 == t).map(|h| h.0)
    }

    #[cfg(feature = "fake-engine")]
    pub fn track_of(&self, row: usize) -> R {
        self.lines[row].at
    }

    #[cfg(feature = "fake-engine")]
    pub fn row_named(&self, title: &str) -> usize {
        self.lines.iter().rposition(|l| l.row.title == title).expect("no such row")
    }

    /// Can this be clicked? (rows of sliders and disabled dropdowns only show their hint)
    fn live(&self, t: Target) -> bool {
        match t {
            Target::Row(i) => match self.lines[i].row.ed {
                Ed::Pick(_) => self.lines[i].opts.enabled,
                _ => true,
            },
            _ => true,
        }
    }

    pub fn set_hover(&mut self, t: Option<Target>, cx: &mut Context<Self>) {
        if self.hover != t {
            self.hover = t;
            cx.notify();
        }
    }

    fn mouse_move(&mut self, p: (f32, f32), left: bool, cx: &mut Context<Self>) {
        match self.pressed {
            Some(Target::Row(i)) if left && matches!(self.lines[i].row.ed, Ed::Dial(_)) => return self.drag(i, p.0, cx),
            Some(Target::ScrollBar) if left => {
                let room = (self.view.h - self.thumb().h).max(1.0);
                self.scroll_to((p.1 - self.grab - self.view.y) / room * (self.content - self.view.h), cx);
                return;
            }
            Some(_) if !left => self.pressed = None,
            _ => {}
        }
        let t = self.hit(p);
        self.set_hover(t, cx);
    }

    fn drag(&mut self, i: usize, x: f32, cx: &mut Context<Self>) {
        if let Ed::Dial(d) = self.lines[i].row.ed {
            let at = self.lines[i].at;
            let (a, b) = d.range();
            let v = a as f32 + (x - at.x) / at.w.max(1.0) * (b - a) as f32;
            self.set_dial(i, d.snap(v), cx);
        }
    }

    fn mouse_down(&mut self, p: (f32, f32), window: &mut Window, cx: &mut Context<Self>) {
        if self.list_open.is_some() {
            return self.close_list(cx); // a click outside the list only closes it
        }
        let t = self.hit(p).filter(|t| self.live(*t));
        self.pressed = t;
        self.focus = t.filter(|t| *t != Target::ScrollBar);
        match t {
            Some(Target::Row(i)) => match self.lines[i].row.ed {
                Ed::Dial(_) => {
                    // only on the track itself: a click on the name must not send it to one end
                    let near = self.scale(window) * 10.0;
                    let at = self.lines[i].at;
                    if p.0 >= at.x - near && p.0 < at.right() + near {
                        self.drag(i, p.0, cx);
                    } else {
                        self.pressed = None;
                    }
                }
                Ed::Pick(_) => {
                    self.pressed = None;
                    self.open_list(i, window, cx);
                }
                _ => {}
            },
            Some(Target::ScrollBar) => {
                let th = self.thumb();
                self.grab = if th.has((th.x, p.1)) { p.1 - th.y } else { th.h / 2.0 };
            }
            _ => {}
        }
        cx.notify();
    }

    fn mouse_up(&mut self, p: (f32, f32), window: &mut Window, cx: &mut Context<Self>) {
        let t = self.pressed.take();
        if let Some(t) = t
            && self.hit(p) == Some(t)
        {
            self.act(t, window, cx);
        }
        cx.notify();
    }

    fn scroll_to(&mut self, y: f32, cx: &mut Context<Self>) {
        let y = y.clamp(0.0, (self.content - self.view.h).max(0.0)).round();
        if y != self.scroll {
            self.scroll = y;
            self.hover = None;
            self.close_list(cx);
            cx.notify();
        }
    }

    fn thumb(&self) -> R {
        let v = self.view;
        let h = (v.h * v.h / self.content.max(1.0)).max(32.0).min(v.h);
        let y = v.y + (v.h - h) * self.scroll / (self.content - v.h).max(1.0);
        r(v.right() - 14.0, y, 14.0, h)
    }

    /// Everything Tab stops at, in order
    fn stops(&self) -> Vec<Target> {
        let mut out: Vec<Target> = (0..self.lines.len()).filter(|&i| self.shown(i)).map(Target::Row).collect();
        out.push(Target::Close);
        out
    }

    fn shown(&self, i: usize) -> bool {
        !self.lines[i].row.advanced || self.advanced
    }

    fn tab(&mut self, back: bool, cx: &mut Context<Self>) {
        let stops = self.stops();
        let at = self.focus.and_then(|f| stops.iter().position(|s| *s == f));
        let n = stops.len();
        let i = match (at, back) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        self.focus = Some(stops[i]);
        // bring it into view
        if let Target::Row(k) = stops[i] {
            let b = self.lines[k].place;
            let pad = 60.0;
            if b.y < self.view.y + pad {
                self.scroll_to(self.scroll - (self.view.y + pad - b.y), cx);
            } else if b.bottom() > self.view.bottom() - pad {
                self.scroll_to(self.scroll + b.bottom() - self.view.bottom() + pad, cx);
            }
        }
        cx.notify();
    }

    fn step_choice(&mut self, i: usize, by: i32, cx: &mut Context<Self>) {
        let o = &self.lines[i].opts;
        let last = o.list.len() as i32 - 1;
        let to = o.sel.map_or(0, |s| (s as i32 + by).clamp(0, last.max(0)));
        self.choose(i, to as usize, cx);
        // the open list follows
        let sel = self.lines[i].opts.sel;
        self.ctl.update(cx, |c, cx| c.list_select(sel, cx));
    }

    pub fn key(&mut self, key: &str, shift: bool, alt: bool, window: &mut Window, cx: &mut Context<Self>) {
        if key == "escape" || key == "f2" || (alt && key == "f4") {
            return self.hide(cx);
        }
        if key != "shift" && key != "alt" && key != "control" {
            self.cues = true;
        }
        if key == "tab" {
            self.close_list(cx);
            return self.tab(shift, cx);
        }
        let Some(focus) = self.focus else {
            return cx.notify();
        };
        match focus {
            Target::Row(i) => match self.lines[i].row.ed {
                Ed::Pick(_) => {
                    let last = self.lines[i].opts.list.len() as i32;
                    match key {
                        "up" | "down" if alt => self.toggle_list(i, window, cx),
                        "f4" | "space" => self.toggle_list(i, window, cx),
                        "enter" => self.close_list(cx),
                        "up" | "left" => self.step_choice(i, -1, cx),
                        "down" | "right" => self.step_choice(i, 1, cx),
                        "home" => self.step_choice(i, -last, cx),
                        "end" => self.step_choice(i, last, cx),
                        k if k.chars().count() == 1 => self.letter(i, k, cx),
                        _ => {}
                    }
                }
                Ed::Dial(d) => {
                    let (a, b) = d.range();
                    let v = d.get(self.cfg(cx));
                    let to = match key {
                        "left" | "down" => v - Dial::STEP,
                        "right" | "up" => v + Dial::STEP,
                        "home" => a,
                        "end" => b,
                        _ => v,
                    };
                    self.set_dial(i, to.clamp(a, b), cx);
                }
                _ if key == "space" || key == "enter" => self.act(focus, window, cx),
                _ => {}
            },
            Target::Close if key == "space" || key == "enter" => self.hide(cx),
            _ => {}
        }
        cx.notify();
    }

    fn toggle_list(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.list_open.is_some() { self.close_list(cx) } else { self.open_list(i, window, cx) }
    }

    /// Typing a letter goes to the next option that starts with it
    fn letter(&mut self, i: usize, k: &str, cx: &mut Context<Self>) {
        let o = &self.lines[i].opts;
        let n = o.list.len();
        let from = o.sel.map_or(0, |s| s + 1);
        if let Some(j) = (0..n).map(|d| (from + d) % n).find(|&j| o.list[j].title.to_lowercase().starts_with(k)) {
            self.step_choice(i, j as i32 - o.sel.unwrap_or(0) as i32, cx);
        }
    }

    // ---- drawing

    /// Moves every running transition one frame on; true while something still moves
    fn step(&mut self) -> bool {
        let dt = self.clock.tick();
        let hover_row = |i: usize, t: Option<Target>| matches!(t, Some(Target::Row(k)) if k == i);
        let mut moving = false;
        for i in 0..self.lines.len() {
            let hot = hover_row(i, self.hover) && self.live(Target::Row(i));
            let down = hover_row(i, self.pressed) && hover_row(i, self.hover) || hover_row(i, self.pressed) && matches!(self.lines[i].row.ed, Ed::Dial(_));
            let l = &mut self.lines[i];
            l.hot.to((hot || down) as u8 as f32);
            l.down.to(down as u8 as f32);
            for t in [&mut l.on, &mut l.hot, &mut l.down] {
                moving |= t.step(dt);
            }
        }
        self.close_hot.to((self.hover == Some(Target::Close)) as u8 as f32);
        self.close_down.to((self.pressed == Some(Target::Close) && self.hover == Some(Target::Close)) as u8 as f32);
        moving |= self.close_hot.step(dt) | self.close_down.step(dt);
        if !moving {
            self.clock.rest();
        }
        moving
    }

    /// The hint of a row now, and the most lines any of its options needs: that height is reserved, so changing a choice
    /// never moves the rest
    fn hint(&self, ui: &mut Ui, i: usize, w: f32) -> (Vec<String>, usize) {
        let (l, t) = (&self.lines[i], theme::HINT);
        if !matches!(l.row.ed, Ed::Pick(_)) {
            let lines = ui.wrap(&l.row.hint, t, w);
            let n = lines.len();
            return (lines, n);
        }
        let detail = |o: Option<usize>| o.and_then(|o| l.opts.list.get(o)).map_or("", |o| o.detail.as_str());
        let now = ui.wrap(&compose(detail(l.opts.sel), &l.row.hint), t, w);
        let mut most = now.len();
        for o in 0..l.opts.list.len() {
            most = most.max(ui.wrap(&compose(detail(Some(o)), &l.row.hint), t, w).len());
        }
        (now, most)
    }

    fn ring(&self, ui: &mut Ui, b: R, radius: f32, t: Target) {
        if self.cues && self.focus == Some(t) {
            let d = ui.p(3.0);
            ui.boxed(b.grow(d), radius + d, None, ui.p(2.0).max(1.0), theme::TEXT);
        }
    }

    fn header(&self, ui: &mut Ui, x: f32, y: f32, gpu: &str) {
        let x = x + ui.p(56.0);
        ui.text("Settings", theme::TITLE, theme::TEXT, x, y - ui.p(4.0), f32::MAX, Align::Left);
        ui.text(gpu, theme::HINT, theme::DIM, x, y + ui.p(28.0), f32::MAX, Align::Left);
    }

    /// A closed dropdown
    fn field(&mut self, ui: &mut Ui, i: usize, b: R) {
        let radius = ui.p(3.0);
        let l = &self.lines[i];
        let (on, hot, open) = (l.opts.enabled, l.hot.eased(), self.list_open == Some(i));
        let name = l.opts.sel.and_then(|s| l.opts.list.get(s)).map_or(CHOOSE.to_string(), |o| o.title.clone());
        let line = if open { theme::TEXT } else { mix(theme::EDGE, theme::DIM, hot * 0.6) };
        let fill = if on { mix(theme::FIELD, theme::FIELD_HOT, hot) } else { mix(theme::FIELD, theme::BG, 0.6) };
        ui.boxed(b, radius, Some(fill), ui.hair(), line);
        let pad = ui.p(12.0);
        ui.text_in(&name, theme::EDIT, if on { theme::TEXT } else { theme::FAINT }, r(b.x + pad, b.y, b.w - pad - ui.p(34.0), b.h), Align::Left);
        ui.chevron(b.right() - ui.p(17.0), b.cy(), 1.0, if on { mix(theme::DIM, theme::TEXT, hot) } else { theme::FAINT });
        self.lines[i].at = b;
        self.ring(ui, b, radius, Target::Row(i));
    }

    /// A fader: the line in its cap is the line of the icon
    fn fader(&mut self, ui: &mut Ui, i: usize, b: R, cfg: &Settings, value_w: f32) {
        let Ed::Dial(d) = self.lines[i].row.ed else { return };
        let (a, z) = d.range();
        let v = d.get(cfg);
        let (cw, ch) = (ui.p(12.0), ui.p(22.0));
        let track = r(b.x + (cw / 2.0).round(), b.y, b.w - value_w - cw, b.h);
        let x = |v: i32| track.x + (v - a) as f32 / (z - a) as f32 * track.w;
        let th = ui.p(4.0);
        let slot = r(track.x, (b.cy() - th / 2.0).round(), track.w, th);
        ui.fill(slot, th / 2.0, theme::EDGE);
        let zero = x(0.clamp(a, z));
        let (from, to) = (zero.min(x(v)), zero.max(x(v)));
        ui.fill(r(from, slot.y, to - from, th), th / 2.0, theme::DARK);
        if a < 0 {
            let w = ui.hair();
            ui.fill(r((zero - w / 2.0).round(), slot.y - ui.p(7.0), w, ui.p(4.0)), 0.0, theme::FAINT);
        }
        let hot = self.lines[i].hot.eased();
        let c = r((x(v) - cw / 2.0).round(), (b.cy() - ch / 2.0).round(), cw, ch);
        let radius = ui.p(3.0);
        ui.fill(c, radius, theme::DARK);
        ui.fill(r(c.x, c.y, c.w, c.h - ui.p(2.0)), radius, mix(theme::DARK, 0x000000, hot * 0.5));
        let lh = ui.p(2.0);
        let mark = r(c.x + ui.p(2.0), (c.y + (c.h - ui.p(2.0) - lh) / 2.0).round(), c.w - 2.0 * ui.p(2.0), lh);
        ui.fill(mark, 0.0, theme::ACCENT);
        ui.text_in(&d.text(v), theme::EDIT, theme::TEXT, r(b.right() - value_w, b.y, value_w, b.h), Align::Right);
        self.lines[i].at = track;
        self.ring(ui, c, radius, Target::Row(i));
    }

    fn expander(&mut self, ui: &mut Ui, i: usize, x: f32, y: f32, w: f32) -> f32 {
        let h = ui.p(32.0);
        let hot = self.lines[i].hot.eased();
        let ink = mix(theme::DIM, theme::TEXT, hot);
        let b = r(x, y, w, h);
        ui.chevron(x + ui.p(5.0), b.cy(), self.advanced as u8 as f32, ink);
        ui.text_in(self.lines[i].row.title, theme::ROW, ink, r(x + ui.p(20.0), y, w, h), Align::Left);
        self.lines[i].place = b;
        self.hits.push((b, Target::Row(i)));
        let tw = ui.width(self.lines[i].row.title, theme::ROW);
        self.ring(ui, r(x - ui.p(4.0), y, ui.p(28.0) + tw, h), ui.p(5.0), Target::Row(i));
        h
    }

    /// Section name on the left, settings in two columns, the control always at the right edge of its column
    fn page(&mut self, ui: &mut Ui, scroll: f32, cfg: &Settings) -> (f32, f32) {
        let (margin, name_w, col_w, gap) = (ui.p(36.0), ui.p(158.0), ui.p(508.0), ui.p(52.0));
        let (ctl_w, ctl_h) = (ui.p(214.0), ui.p(32.0));
        let width = 2.0 * margin + name_w + 2.0 * col_w + gap;
        let mut y = margin + ui.p(44.0) + ui.p(26.0) - scroll;
        for s in 0..self.heads.len() {
            ui.fill(r(margin, y, width - 2.0 * margin, ui.hair()), 0.0, theme::LINE);
            y += ui.p(20.0);
            ui.text(self.heads[s], theme::HEAD, theme::TEXT, margin, y, name_w, Align::Left);
            let rows: Vec<usize> = (0..self.lines.len()).filter(|&i| self.lines[i].section == s && self.shown(i)).collect();
            // the expander takes a line of its own
            let mut lines: Vec<Vec<usize>> = vec![Vec::new()];
            for i in rows {
                let own = self.lines[i].row.ed == Ed::Expander;
                if own || lines.last().unwrap().len() == 2 {
                    lines.push(Vec::new());
                }
                lines.last_mut().unwrap().push(i);
                if own {
                    lines.push(Vec::new());
                }
            }
            for pair in lines.into_iter().filter(|l| !l.is_empty()) {
                let mut tallest = 0.0f32;
                for (c, &i) in pair.iter().enumerate() {
                    let x = margin + name_w + c as f32 * (col_w + gap);
                    let ed = self.lines[i].row.ed;
                    if ed == Ed::Expander {
                        tallest = self.expander(ui, i, x, y - ui.p(6.0), col_w) - ui.p(8.0);
                        continue;
                    }
                    let sw = matches!(ed, Ed::Switch(_));
                    let text_w = col_w - if sw { ui.p(46.0 + 28.0) } else { ctl_w + ui.p(24.0) };
                    let (hint, most) = self.hint(ui, i, text_w);
                    let enabled = !matches!(ed, Ed::Pick(_)) || self.lines[i].opts.enabled;
                    let (title, key) = (self.lines[i].row.title, self.lines[i].row.key);
                    let (hot, down, on) = (self.lines[i].hot.eased(), self.lines[i].down.eased(), self.lines[i].on.eased());
                    ui.text(title, theme::ROW, if enabled { theme::TEXT } else { theme::FAINT }, x, y, text_w, Align::Left);
                    if !key.is_empty() {
                        let tx = x + ui.width(title, theme::ROW) + ui.p(9.0);
                        ui.text(key, theme::KEY, theme::DIM, tx, y, f32::MAX, Align::Left);
                    }
                    ui.para(&hint, theme::HINT, if enabled { theme::DIM } else { theme::FAINT }, x, y + ui.line_h(theme::ROW) + ui.p(2.0));
                    let h = (ui.line_h(theme::ROW) + ui.p(2.0) + most as f32 * ui.line_h(theme::HINT)).max(ctl_h);
                    let b = r(x + col_w - ctl_w, y, ctl_w, ctl_h);
                    let whole = r(x, y - ui.p(8.0), col_w, h + ui.p(16.0));
                    self.lines[i].place = whole;
                    match ed {
                        Ed::Switch(_) => {
                            let b = r(x + col_w - ui.p(46.0), y + ui.p(1.0), ui.p(46.0), ui.p(24.0));
                            self.hits.push((whole, Target::Row(i)));
                            Self::slide(ui, b, on, hot, down);
                            self.ring(ui, b, ui.p(4.0), Target::Row(i));
                        }
                        Ed::Pick(_) => {
                            self.field(ui, i, b);
                            self.hits.push((b, Target::Row(i)));
                        }
                        Ed::Dial(_) => {
                            self.fader(ui, i, b, cfg, ui.p(58.0));
                            self.hits.push((b, Target::Row(i)));
                        }
                        Ed::Expander => {}
                    }
                    tallest = tallest.max(h);
                }
                y += tallest + ui.p(20.0);
            }
            y += ui.p(2.0);
        }
        (width, y + scroll + ui.p(6.0))
    }

    /// Slide switch: moving the block uncovers the colour underneath
    fn slide(ui: &mut Ui, b: R, on: f32, hot: f32, down: f32) {
        ui.fill(b, ui.p(4.0), mix(mix(theme::SLOT, theme::EDGE, hot), mix(theme::DARK, 0x000000, hot * 0.6), on));
        let d = ui.p(3.0);
        let block = ui.p(20.0);
        let travel = b.w - 2.0 * d - block;
        // pressed: the block gives a little towards the other side
        let give = ui.p(3.0) * down * (1.0 - 2.0 * on);
        let x = (b.x + d + travel * on + give).round();
        if on > 0.0 {
            // the uncovered part of the slot
            ui.fill(r(b.x + d + ui.p(4.0), (b.cy() - ui.p(3.0)).round(), ((x - b.x - d - ui.p(8.0)) * on).max(0.0), ui.p(6.0)), ui.p(1.0), mix(theme::DARK, theme::ACCENT, on));
        }
        let c = r(x, b.y + d, block, b.h - 2.0 * d);
        ui.fill(c, ui.p(2.0), mix(theme::BLOCK, theme::BLOCK_HOT, hot));
        for n in [-1.0f32, 0.0, 1.0] {
            let w = ui.hair();
            ui.fill(r((c.x + c.w / 2.0 + n * 4.0 * ui.s - w / 2.0).round(), c.y + ui.p(5.0), w, c.h - 2.0 * ui.p(5.0)), 0.0, theme::RIB);
        }
    }

    fn footer(&mut self, ui: &mut Ui, size: (f32, f32)) {
        let f = r(0.0, size.1 - ui.p(FOOT), size.0, ui.p(FOOT));
        let margin = ui.p(36.0);
        ui.fill(f, 0.0, theme::BG);
        ui.fill(r(0.0, f.y, f.w, ui.hair()), 0.0, theme::LINE);
        let (bw, bh) = (ui.p(108.0), ui.p(36.0));
        let b = r(f.w - margin - bw, (f.cy() - bh / 2.0).round(), bw, bh);
        ui.text_in(FOOTER, theme::HINT, theme::DIM, r(margin, f.y, b.x - margin - ui.p(24.0), f.h), Align::Left);
        let (hot, down) = (self.close_hot.eased(), self.close_down.eased());
        ui.fill(b, ui.p(3.0), mix(theme::DARK, 0x000000, hot * 0.6 + down * 0.4));
        ui.text_in("Close", theme::BUTTON, theme::ON_DARK, b, Align::Center);
        // what scrolls under the footer cannot be clicked through it
        self.hits.retain(|(r, _)| r.y < f.y);
        self.hits.push((b, Target::Close));
        self.ring(ui, b, ui.p(5.0), Target::Close);
    }

    fn scrollbar(&mut self, ui: &mut Ui) {
        if self.content <= self.view.h + 1.0 {
            return;
        }
        let th = self.thumb();
        let hot = self.hover == Some(Target::ScrollBar) || self.pressed == Some(Target::ScrollBar);
        let w = if hot { ui.p(7.0) } else { ui.p(4.0) };
        ui.fill(r(self.view.right() - w - ui.p(3.0), th.y + ui.p(3.0), w, th.h - 2.0 * ui.p(3.0)), w / 2.0, if hot { theme::DIM } else { theme::FAINT });
        self.hits.push((r(self.view.right() - ui.p(14.0), self.view.y, ui.p(14.0), self.view.h), Target::ScrollBar));
    }

    /// Runs only while the window is shown: the monitors, and the audio names until they are there, have no event
    pub fn watch(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(1000)).await;
                let on = this.update(cx, |this, cx| {
                    let on = win::visible(this.hwnd);
                    if on && this.list_open.is_none() {
                        this.sync(cx);
                    }
                    on
                });
                if !on.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }
}

/// Height of the footer, unscaled
const FOOT: f32 = 68.0;

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn += 1;
        if self.step() {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let cfg = self.cfg(cx).clone();
        let gpu = self.ctl.read(cx).gpu.as_ref().map_or("Nitid".to_string(), |g| format!("Nitid  \u{b7}  {}", g.label));
        let mut widths = std::mem::take(&mut self.widths);
        let mut ui = Ui::new(window, self.scale(window), &mut widths);
        let sf = ui.sf;
        let v = window.viewport_size();
        let size = ((f32::from(v.width) * sf).round(), (f32::from(v.height) * sf).round());
        self.hits.clear();
        ui.fill(r(0.0, 0.0, size.0, size.1), 0.0, theme::BG);
        self.view = r(0.0, 0.0, size.0, size.1 - ui.p(FOOT));
        self.scroll = self.scroll.min((self.content - self.view.h).max(0.0));
        let logo_at = (ui.p(36.0), ui.p(36.0) - self.scroll);
        ui.clip(Some(self.view));
        self.header(&mut ui, logo_at.0, logo_at.1, &gpu);
        self.content = self.page(&mut ui, self.scroll, &cfg).1;
        ui.clip(None);
        self.footer(&mut ui, size);
        self.scrollbar(&mut ui);
        let logo_px = ui.p(42.0);
        let logo = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, theme::logo(logo_px).to_vec()));
        let list = ui.finish();
        self.widths = widths;

        let hand = self.hover.is_some_and(|t| t != Target::ScrollBar && self.live(t));
        let this = cx.entity();
        let events = canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                list.paint(window, cx);
                // window-wide, so a drag goes on outside the control
                let e = this.clone();
                window.on_mouse_event(move |m: &MouseMoveEvent, phase, window, cx| {
                    if phase.bubble() {
                        e.update(cx, |this, cx| {
                            let p = this.at(m.position, window);
                            this.mouse_move(p, m.pressed_button == Some(MouseButton::Left), cx)
                        });
                    }
                });
                let e = this.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase.bubble() {
                        e.update(cx, |this, cx| if this.pressed.is_none() { this.set_hover(None, cx) });
                    }
                });
                let e = this.clone();
                window.on_mouse_event(move |m: &MouseDownEvent, phase, window, cx| {
                    if phase.bubble() && m.button == MouseButton::Left {
                        e.update(cx, |this, cx| {
                            let p = this.at(m.position, window);
                            this.mouse_down(p, window, cx)
                        });
                    }
                });
                let e = this.clone();
                window.on_mouse_event(move |m: &MouseUpEvent, phase, window, cx| {
                    if phase.bubble() && m.button == MouseButton::Left {
                        e.update(cx, |this, cx| {
                            let p = this.at(m.position, window);
                            this.mouse_up(p, window, cx)
                        });
                    }
                });
                let e = this.clone();
                window.on_mouse_event(move |m: &ScrollEvent, phase, window, cx| {
                    if phase.bubble() {
                        e.update(cx, |this, cx| {
                            // three lines per notch in Windows: 120 pixels, as in the C# window
                            let dy = match m.delta {
                                ScrollDelta::Lines(l) => l.y * 40.0 * this.scale(window),
                                ScrollDelta::Pixels(p) => f32::from(p.y) * window.scale_factor(),
                            };
                            this.scroll_to(this.scroll - dy, cx)
                        });
                    }
                });
            },
        )
        .size_full();

        div()
            .size_full()
            .track_focus(&self.handle)
            .cursor(if hand { CursorStyle::PointingHand } else { CursorStyle::Arrow })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                this.key(&k.key, k.modifiers.shift, k.modifiers.alt, window, cx);
                cx.stop_propagation();
            }))
            .child(events)
            .child(img(logo).absolute().left(px(logo_at.0 / sf)).top(px(logo_at.1 / sf)).w(px(logo_px / sf)).h(px(logo_px / sf)))
    }
}
