//! The windows without a frame: the open list of a dropdown, the right-click menu and its submenus. They are built once
//! and shown again with new content; the content is drawn before the window becomes visible.

use crate::app::Ctl;
use crate::draw::*;
use crate::model::{Act, Item, Options};
use crate::settings_window::SettingsView;
use crate::{theme, win};
use gpui::{
    Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Render, Styled as _, Task, WeakEntity, Window, canvas, div,
};
use std::time::Duration;

pub enum Content {
    Empty,
    List { opts: Options, row: usize, from: WeakEntity<SettingsView>, min_w: f32 },
    /// level 0 is the menu itself, 1 its open submenu
    Menu { items: Vec<Item>, level: usize },
}

pub struct PopupView {
    ctl: Entity<Ctl>,
    pub hwnd: isize,
    pub content: Content,
    pub hot: Option<usize>,
    /// The entry whose submenu is open
    pub sub: Option<usize>,
    waiting: Option<Task<()>>,
    scale: f32,
    rows: Vec<(R, usize)>,
    widths: Widths,
    handle: FocusHandle,
}

// sizes, unscaled
const PAD: f32 = 5.0;
const ROW: f32 = 31.0;
const SEP: f32 = 11.0;
const HEAD: f32 = 38.0;
/// Room for the tick, left of the text
const LEAD: f32 = 34.0;
const RADIUS: f32 = 2.0;

impl PopupView {
    pub fn new(ctl: Entity<Ctl>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let handle = cx.focus_handle();
        handle.focus(window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            // the menu lost the focus: a click anywhere else closes it
            if !window.is_window_active() && matches!(this.content, Content::Menu { level: 0, .. }) && !win::offscreen() {
                this.ctl.update(cx, |c, cx| c.close_menu(cx));
            }
        })
        .detach();
        Self {
            ctl,
            hwnd: win::hwnd_of(window),
            content: Content::Empty,
            hot: None,
            sub: None,
            waiting: None,
            scale: 1.0,
            rows: Vec::new(),
            widths: Widths::new(),
            handle,
        }
    }

    /// New content; returns the size it needs in physical pixels
    pub fn set(&mut self, content: Content, hot: Option<usize>, scale: f32, window: &mut Window, cx: &mut Context<Self>) -> (f32, f32) {
        self.content = content;
        self.hot = hot;
        self.sub = None;
        self.waiting = None;
        self.scale = scale;
        cx.notify();
        let mut widths = std::mem::take(&mut self.widths);
        let size = {
            let mut ui = Ui::new(window, scale, &mut widths);
            self.measure(&mut ui)
        };
        self.widths = widths;
        size
    }

    fn measure(&self, ui: &mut Ui) -> (f32, f32) {
        let edge = 2.0 * (ui.hair() + ui.p(PAD));
        match &self.content {
            Content::Empty => (1.0, 1.0),
            Content::List { opts, min_w, .. } => {
                let (mut w, mut h) = (0.0f32, edge);
                for o in &opts.list {
                    w = w.max(ui.width(&o.title, theme::MENU_TEXT)).max(ui.width(&o.detail, theme::MENU_DETAIL));
                    h += self.entry_h(ui, !o.detail.is_empty());
                }
                ((w + ui.p(2.0 * 16.0) + edge).min(ui.p(760.0)).max(*min_w), h)
            }
            Content::Menu { items, .. } => {
                let (mut w, mut h) = (0.0f32, edge);
                for it in items {
                    match it {
                        Item::Sep => h += ui.p(SEP),
                        Item::Head(a, b) => {
                            w = w.max(ui.p(20.0) + ui.width(a, theme::MENU_HEAD) + ui.p(28.0) + ui.width(b, theme::MENU_DETAIL) + ui.p(14.0));
                            h += ui.p(HEAD);
                        }
                        Item::Entry { text, key, .. } => {
                            let right = ui.p(28.0) + ui.width(key, theme::MENU_KEY).max(ui.p(10.0)) + ui.p(12.0);
                            w = w.max(ui.p(LEAD) + ui.width(text, theme::MENU_TEXT) + right);
                            h += ui.p(ROW);
                        }
                    }
                }
                (w + edge, h)
            }
        }
    }

    fn entry_h(&self, ui: &Ui, detailed: bool) -> f32 {
        if detailed { ui.p(54.0) } else { ui.p(36.0) }
    }

    pub fn row_rect(&self, i: usize) -> Option<R> {
        self.rows.iter().find(|(_, k)| *k == i).map(|(r, _)| *r)
    }

    fn draw(&mut self, ui: &mut Ui, size: (f32, f32)) {
        let edge = ui.hair();
        self.rows.clear();
        let (hot, sub) = (self.hot, self.sub);
        ui.boxed(r(0.0, 0.0, size.0, size.1), 0.0, Some(theme::MENU), edge, theme::MENU_EDGE);
        let pad = edge + ui.p(PAD);
        let (x, w) = (pad, size.0 - 2.0 * pad);
        let mut y = pad;
        match &self.content {
            Content::Empty => {}
            Content::List { opts, .. } => {
                for (i, o) in opts.list.iter().enumerate() {
                    let b = r(x, y, w, self.entry_h(ui, !o.detail.is_empty()));
                    let on = hot == Some(i);
                    if on {
                        ui.fill(b, ui.p(RADIUS), theme::DARK);
                    }
                    let (ink, soft) = if on { (theme::ON_DARK, theme::ON_DARK_DIM) } else { (theme::TEXT, theme::DIM) };
                    let tx = b.x + ui.p(16.0);
                    let tw = b.w - ui.p(2.0 * 14.0);
                    if opts.sel == Some(i) && opts.enabled {
                        ui.fill(r(b.x + ui.p(5.0), b.y + ui.p(10.0), ui.p(3.0), b.h - 2.0 * ui.p(10.0)), 0.0, ink);
                    }
                    if o.detail.is_empty() {
                        ui.text_in(&o.title, theme::MENU_TEXT, ink, r(tx, b.y, tw, b.h), Align::Left);
                    } else {
                        ui.text(&o.title, theme::MENU_TEXT, ink, tx, b.y + ui.p(8.0), tw, Align::Left);
                        ui.text(&o.detail, theme::MENU_DETAIL, soft, tx, b.y + ui.p(29.0), tw, Align::Left);
                    }
                    self.rows.push((b, i));
                    y += b.h;
                }
            }
            Content::Menu { items, .. } => {
                for (i, it) in items.iter().enumerate() {
                    match it {
                        Item::Sep => {
                            let h = ui.p(SEP);
                            ui.fill(r(x + ui.p(8.0), (y + h / 2.0).floor(), w - ui.p(16.0), edge), 0.0, theme::LINE);
                            y += h;
                        }
                        Item::Head(a, b) => {
                            let h = ui.p(HEAD);
                            ui.text_in(a, theme::MENU_HEAD, theme::TEXT, r(x + ui.p(13.0), y, w, h), Align::Left);
                            ui.text_in(b, theme::MENU_DETAIL, theme::DIM, r(x, y, w - ui.p(12.0), h), Align::Right);
                            y += h;
                        }
                        Item::Entry { text, key, check, act } => {
                            let b = r(x, y, w, ui.p(ROW));
                            let on = hot == Some(i) || sub == Some(i);
                            if on {
                                ui.fill(b, ui.p(RADIUS), theme::DARK);
                            }
                            let (ink, soft) = if on { (theme::ON_DARK, theme::ON_DARK_DIM) } else { (theme::TEXT, theme::DIM) };
                            ui.text_in(text, theme::MENU_TEXT, ink, r(b.x + ui.p(LEAD), b.y, b.w, b.h), Align::Left);
                            if *check == Some(true) {
                                ui.check(b.x + ui.p(17.0), b.cy(), ink);
                            }
                            if matches!(act, Act::Sub(_)) {
                                ui.chevron(b.right() - ui.p(14.0), b.cy(), 0.0, soft);
                            } else {
                                ui.text_in(key, theme::MENU_KEY, soft, r(b.x, b.y, b.w - ui.p(12.0), b.h), Align::Right);
                            }
                            self.rows.push((b, i));
                            y += b.h;
                        }
                    }
                }
            }
        }
    }

    fn entry(&self, i: usize) -> Option<&Act> {
        match &self.content {
            Content::Menu { items, .. } => match items.get(i)? {
                Item::Entry { act, .. } => Some(act),
                _ => None,
            },
            _ => None,
        }
    }

    fn level(&self) -> Option<usize> {
        match self.content {
            Content::Menu { level, .. } => Some(level),
            _ => None,
        }
    }

    fn at(&self, p: gpui::Point<gpui::Pixels>, window: &Window) -> Option<usize> {
        let sf = window.scale_factor();
        let p = (f32::from(p.x) * sf, f32::from(p.y) * sf);
        self.rows.iter().find(|(r, _)| r.has(p)).map(|r| r.1)
    }

    fn point(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        if self.hot == i {
            return;
        }
        self.hot = i;
        cx.notify();
        if self.level() != Some(0) || i.is_none() {
            return;
        }
        // resting on an entry opens its submenu, or closes the one that is open
        let to = i.filter(|&i| matches!(self.entry(i), Some(Act::Sub(_))));
        self.waiting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(win::menu_delay())).await;
            let _ = this.update(cx, |this, cx| {
                if this.sub != to {
                    this.open_sub(to, false, cx);
                }
            });
        }));
    }

    pub fn open_sub(&mut self, i: Option<usize>, select: bool, cx: &mut Context<Self>) {
        self.waiting = None;
        self.sub = i;
        cx.notify();
        let sub = i.and_then(|i| match self.entry(i) {
            Some(Act::Sub(items)) => Some((items.clone(), self.row_rect(i)?)),
            _ => None,
        });
        let (hwnd, scale) = (self.hwnd, self.scale);
        self.ctl.update(cx, |c, cx| c.show_submenu(sub, hwnd, scale, select, cx));
    }

    pub fn click(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Content::List { row, from, .. } = &self.content {
            let row = *row;
            let _ = from.update(cx, |s, cx| s.picked(row, i, cx));
            return;
        }
        match self.entry(i).cloned() {
            Some(Act::Sub(_)) => self.open_sub(Some(i), false, cx),
            Some(act) => self.ctl.update(cx, |c, cx| c.menu_act(act, cx)),
            None => {}
        }
    }

    /// The menu has the keyboard also while a submenu is open: `inner` is that submenu
    fn key(&mut self, key: &str, inner: Option<Entity<PopupView>>, cx: &mut Context<Self>) {
        if self.level() != Some(0) {
            return;
        }
        let inside = inner.filter(|s| self.sub.is_some() && s.read(cx).hot.is_some());
        match (key, &inside) {
            ("escape", None) => return self.ctl.update(cx, |c, cx| c.close_menu(cx)),
            ("escape" | "left", Some(_)) => return self.open_sub(None, false, cx),
            ("right" | "enter" | "space", None) => {
                if let Some(i) = self.hot
                    && matches!(self.entry(i), Some(Act::Sub(_)))
                {
                    return self.open_sub(Some(i), true, cx);
                }
            }
            _ => {}
        }
        match inside {
            Some(s) => s.update(cx, |s, cx| s.walk(key, cx)),
            None => {
                self.walk(key, cx);
                self.waiting = None;
                if self.sub.is_some() && self.sub != self.hot {
                    self.open_sub(None, false, cx);
                }
            }
        }
    }

    fn walk(&mut self, key: &str, cx: &mut Context<Self>) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let at = self.hot.and_then(|h| self.rows.iter().position(|r| r.1 == h));
        let to = match key {
            "down" => at.map_or(0, |a| (a + 1) % n),
            "up" => at.map_or(n - 1, |a| (a + n - 1) % n),
            "home" => 0,
            "end" => n - 1,
            "enter" | "space" => {
                if let Some(h) = self.hot {
                    self.click(h, cx);
                }
                return;
            }
            k if k.chars().count() == 1 => {
                // a letter goes to the next entry that starts with it, and runs it when it is the only one
                let starts = |i: usize| match &self.content {
                    Content::Menu { items, .. } => matches!(&items[self.rows[i].1], Item::Entry { text, .. } if text.to_lowercase().starts_with(k)),
                    _ => false,
                };
                let all: Vec<usize> = (0..n).filter(|&i| starts(i)).collect();
                match all.as_slice() {
                    [] => return,
                    [one] => return self.click(self.rows[*one].1, cx),
                    many => many.iter().copied().find(|&i| at.is_none_or(|a| i > a)).unwrap_or(many[0]),
                }
            }
            _ => return,
        };
        self.hot = Some(self.rows[to].1);
        cx.notify();
    }
}

impl Render for PopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut widths = std::mem::take(&mut self.widths);
        let mut ui = Ui::new(window, self.scale, &mut widths);
        let v = window.viewport_size();
        let size = ((f32::from(v.width) * ui.sf).round(), (f32::from(v.height) * ui.sf).round());
        self.draw(&mut ui, size);
        let list = ui.finish();
        self.widths = widths;
        let this = cx.entity();
        div()
            .size_full()
            .track_focus(&self.handle)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let inner = this.ctl.read(cx).submenu();
                this.key(&e.keystroke.key, inner, cx);
                cx.stop_propagation();
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        list.paint(window, cx);
                        let e = this.clone();
                        window.on_mouse_event(move |m: &MouseMoveEvent, phase, window, cx| {
                            if phase.bubble() {
                                e.update(cx, |this, cx| {
                                    let i = this.at(m.position, window);
                                    if i.is_some() || this.sub.is_none() {
                                        this.point(i, cx);
                                    }
                                });
                            }
                        });
                        let e = this.clone();
                        window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                            if phase.bubble() {
                                e.update(cx, |this, cx| if this.level().is_some() && this.sub.is_none() { this.point(None, cx) });
                            }
                        });
                        let e = this.clone();
                        window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                            if phase.bubble() {
                                e.update(cx, |this, cx| {
                                    if let Some(i) = this.hot.filter(|&i| matches!(this.entry(i), Some(Act::Sub(_)))) {
                                        this.open_sub(Some(i), false, cx);
                                    }
                                });
                                let _ = window;
                            }
                        });
                        let e = this.clone();
                        window.on_mouse_event(move |m: &MouseUpEvent, phase, window, cx| {
                            if phase.bubble() && matches!(m.button, MouseButton::Left | MouseButton::Right) {
                                e.update(cx, |this, cx| {
                                    if let Some(i) = this.at(m.position, window)
                                        && !matches!(this.entry(i), Some(Act::Sub(_)))
                                    {
                                        this.click(i, cx);
                                    }
                                });
                            }
                        });
                    },
                )
                .size_full(),
            )
    }
}
