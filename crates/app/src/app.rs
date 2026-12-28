//! The controller: holds the settings, talks to the engine, saves, and owns the settings window and the menu.
//! Windows are moved and shown in spawned tasks, because that sends messages back into GPUI.

use crate::draw::Tween;
use crate::host::Host;
use crate::model::*;
use crate::popup::{Content, PopupView};
use crate::settings_window::SettingsView;
use crate::theme;
use crate::win::{self, Gpu};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Context, Entity, Task, TitlebarOptions, WeakEntity, WindowBounds, WindowKind,
    WindowOptions, point, px, size,
};
use nitid_engine::{Action, Event, Settings};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub struct Ctl {
    pub host: Rc<dyn Host>,
    pub cfg: Settings,
    pub gpu: Option<Gpu>,
    /// Off for pictures: nothing is written to disk
    pub persist: bool,
    settings: Option<Shown<SettingsView>>,
    list: Option<Shown<PopupView>>,
    menu: Option<Shown<PopupView>>,
    sub: Option<Shown<PopupView>>,
    save: Option<Task<()>>,
    dirty: bool,
    reveal: Option<Task<()>>,
}

pub struct Shown<V: 'static> {
    pub view: Entity<V>,
    pub window: AnyWindowHandle,
    pub hwnd: isize,
}

impl<V> Clone for Shown<V> {
    fn clone(&self) -> Self {
        Self { view: self.view.clone(), window: self.window, hwnd: self.hwnd }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    List,
    Menu,
    Sub,
}

impl Ctl {
    pub fn new(host: Rc<dyn Host>, cfg: Settings, gpu: Option<Gpu>) -> Self {
        Self {
            host,
            cfg,
            gpu,
            persist: true,
            settings: None,
            list: None,
            menu: None,
            sub: None,
            save: None,
            dirty: false,
            reveal: None,
        }
    }

    // ---- settings

    pub fn world(&self) -> World {
        let (ins, outs) = self.host.audio_endpoints();
        // the engine reads the names in the background and sends DevicesChanged when they are ready
        let ready = self.host.audio_endpoints_ready();
        World {
            devices: self.host.devices(),
            formats: self.host.formats().into_iter().map(|f| (f.key, f.label)).collect(),
            monitors: win::monitors()
                .into_iter()
                .map(|m| {
                    let title = format!("{}, {}x{}", m.device.replace(r"\\.\DISPLAY", "Monitor "), m.w, m.h);
                    (m.device, opt(title, if m.primary { "The primary monitor." } else { "" }))
                })
                .collect(),
            audio: ready.then_some((ins, outs)),
            luts: self.host.lut_files(),
        }
    }

    /// cfg was changed here: push it to the engine and save it a moment later
    pub fn apply(&mut self, e: Effect, cx: &mut Context<Self>) {
        self.host.apply(self.cfg.clone(), e.restart, e.relayout);
        self.save_soon(cx);
        cx.notify();
    }

    /// Once, 400 ms after the last change (a dragged slider changes a setting many times)
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let _ = this.update(cx, |this, _| this.flush());
        }));
    }

    pub fn flush(&mut self) {
        if std::mem::take(&mut self.dirty) && self.persist {
            self.cfg.save();
        }
    }

    pub fn event(&mut self, e: Event, cx: &mut Context<Self>) {
        match e {
            Event::OpenSettings => self.toggle_settings(cx),
            Event::OpenMenu { x, y } => self.open_menu(x, y, cx),
            Event::SettingsChanged(s) => {
                self.cfg = *s;
                self.save_soon(cx);
                cx.notify();
            }
            Event::DevicesChanged => cx.notify(),
            Event::Closed => {
                self.flush();
                std::process::exit(0);
            }
        }
    }

    // ---- the settings window

    /// Opens a hidden window. `place` is only its first size; it is moved before it is shown.
    fn open<V: gpui::Render>(cx: &mut AsyncApp, kind: WindowKind, title: Option<&'static str>, build: impl FnOnce(&mut gpui::Window, &mut Context<V>) -> V + 'static) -> Task<anyhow::Result<Shown<V>>> {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.0), px(0.0)), size: size(px(400.0), px(300.0)) })),
            titlebar: title.map(|t| TitlebarOptions { title: Some(t.into()), ..Default::default() }),
            focus: false,
            show: false,
            kind,
            is_resizable: false,
            is_minimizable: false,
            inactive_frame_interval: None,
            low_power_frame_interval: None,
            ..Default::default()
        };
        let opened = cx.update(|cx| cx.open_window(options, move |window, cx| cx.new(|cx| build(window, cx))));
        cx.spawn(async move |cx| {
            let handle = opened.await?;
            let (view, hwnd) = handle.update(cx, |_, window, cx| (cx.entity(), win::hwnd_of(window)))?;
            Ok(Shown { view, window: handle.into(), hwnd })
        })
    }

    async fn settings_window(this: &WeakEntity<Self>, cx: &mut AsyncApp, forced: Option<f32>) -> anyhow::Result<Shown<SettingsView>> {
        if let Some(s) = this.update(cx, |c, _| c.settings.clone())? {
            return Ok(s);
        }
        let ctl = this.upgrade().ok_or_else(|| anyhow::anyhow!("closing"))?;
        let s = Self::open(cx, WindowKind::Normal, Some("Nitid settings"), move |window, cx| {
            window.on_window_should_close(cx, |window, cx| {
                // closing only hides it
                if let Some(Some(view)) = window.root::<SettingsView>() {
                    view.update(cx, |v, cx| v.hide(cx));
                }
                false
            });
            SettingsView::new(ctl, forced, window, cx)
        })
        .await?;
        win::set_owner(s.hwnd, this.update(cx, |c, _| c.host.window())?);
        win::title_bar(s.hwnd, theme::BG, theme::TEXT, theme::LINE);
        // two of these can race (F2 while the hidden window is being built): the first one stays
        this.update(cx, |c, _| c.settings.get_or_insert(s.clone()).clone())
    }

    /// Builds the window and paints it once far off every screen, so F2 only has to show it
    pub fn prepare_settings(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let s = Self::settings_window(&this, cx, None).await?;
            if win::visible(s.hwnd) || this.update(cx, |c, _| c.reveal.is_some())? {
                return Ok(());
            }
            Self::measure(&s, cx, (-20000, -20000))?;
            win::show(s.hwnd, false);
            cx.background_executor().timer(Duration::from_millis(120)).await;
            if !this.update(cx, |c, _| c.reveal.is_some())? {
                win::hide(s.hwnd);
            }
            for slot in [Slot::Menu, Slot::Sub, Slot::List] {
                Self::popup(&this, cx, slot).await?;
            }
            anyhow::Ok(())
        })
        .detach();
    }

    /// Sizes the window for the monitor at a point and leaves it there; returns its size
    fn measure(s: &Shown<SettingsView>, cx: &mut AsyncApp, at: (i32, i32)) -> anyhow::Result<(i32, i32)> {
        win::move_to(s.hwnd, at.0, at.1); // another monitor can have another scale
        let (w, h, scale) = s.window.update(cx, |_, window, cx| {
            s.view.update(cx, |v, cx| {
                v.sync(cx);
                let (w, h) = v.natural(window, cx);
                (w, h, v.scale(window))
            })
        })?;
        let (w, h) = SettingsView::fitted(s.hwnd, w, h, scale).unwrap_or((900, 700));
        win::place(s.hwnd, win::Rc { x: at.0, y: at.1, w, h });
        Ok((w, h))
    }

    /// F2 on the preview: shows the window, or closes it when it is already up
    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        let up = self.settings.as_ref().is_some_and(|s| win::visible(s.hwnd) && win::bounds(s.hwnd).is_some_and(|b| b.x > -15000 || win::offscreen()));
        if up { self.hide_settings(cx) } else { self.reveal_settings(cx) }
    }

    /// Shows the window with the current values: a short fade while it rises a few pixels into place
    pub fn reveal_settings(&mut self, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.reveal = Some(cx.spawn(async move |this, cx| {
            let _ = Self::reveal(&this, cx).await;
            let _ = this.update(cx, |c, _| c.reveal = None);
        }));
    }

    async fn reveal(this: &WeakEntity<Self>, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let s = Self::settings_window(this, cx, None).await?;
        let on_screen = win::visible(s.hwnd) && win::bounds(s.hwnd).is_some_and(|b| b.x > -15000 || win::offscreen());
        if on_screen {
            win::focus(s.hwnd);
            return Ok(());
        }
        win::hide(s.hwnd);
        win::title_bar(s.hwnd, theme::BG, theme::TEXT, theme::LINE); // GPUI sets its own after a Windows theme change
        let owner = this.update(cx, |c, _| c.host.window())?;
        // centred over the video window, inside its monitor
        let anchor = win::bounds(owner).filter(|_| owner != 0 && !win::minimized(owner));
        let (wa, scale) = anchor.map_or_else(|| win::screen_at(0, 0), |a| win::screen_at(a.x + a.w / 2, a.y + a.h / 2));
        let a = anchor.unwrap_or(wa);
        let (w, h) = Self::measure(&s, cx, (wa.x, wa.y))?;
        let x = (a.x + (a.w - w) / 2).min(wa.right() - w).max(wa.x);
        let y = (a.y + (a.h - h) / 2).min(wa.bottom() - h).max(wa.y);
        let rise = 12.0 * scale;
        win::opacity(s.hwnd, Some(0.0));
        win::move_to(s.hwnd, x, y + rise as i32);
        win::show(s.hwnd, true);
        cx.update(|cx| s.view.update(cx, |v, cx| v.watch(cx)));
        let mut t = Tween::new(170.0);
        t.to(1.0);
        let mut last = Instant::now();
        while t.eased() < 1.0 {
            cx.background_executor().timer(Duration::from_millis(7)).await;
            t.step(last.elapsed().as_secs_f32() * 1000.0);
            last = Instant::now();
            win::opacity(s.hwnd, Some(t.eased()));
            win::move_to(s.hwnd, x, y + (rise * (1.0 - t.eased())).round() as i32);
        }
        win::opacity(s.hwnd, None);
        Ok(())
    }

    pub fn hide_settings(&mut self, cx: &mut Context<Self>) {
        let (Some(s), owner) = (self.settings.clone(), self.host.window()) else { return };
        self.reveal = None;
        cx.spawn(async move |_, _| {
            win::hide(s.hwnd);
            win::opacity(s.hwnd, None);
            win::focus(owner);
        })
        .detach();
    }

    // ---- lists and menus

    async fn popup(this: &WeakEntity<Self>, cx: &mut AsyncApp, slot: Slot) -> anyhow::Result<Shown<PopupView>> {
        fn at(c: &mut Ctl, slot: Slot) -> &mut Option<Shown<PopupView>> {
            match slot {
                Slot::List => &mut c.list,
                Slot::Menu => &mut c.menu,
                Slot::Sub => &mut c.sub,
            }
        }
        if let Some(p) = this.update(cx, |c, _| at(c, slot).clone())? {
            return Ok(p);
        }
        let ctl = this.upgrade().ok_or_else(|| anyhow::anyhow!("closing"))?;
        let p = Self::open(cx, WindowKind::PopUp, None, move |window, cx| PopupView::new(ctl, window, cx)).await?;
        win::make_popup(p.hwnd, slot != Slot::Menu);
        win::popup_corners(p.hwnd, theme::MENU_EDGE);
        this.update(cx, |c, _| at(c, slot).get_or_insert(p.clone()).clone())
    }

    /// Fills a popup, puts it where `place` says for its size, and shows it
    async fn show_popup(this: &WeakEntity<Self>, cx: &mut AsyncApp, slot: Slot, content: Content, hot: Option<usize>, scale: f32, owner: isize, place: impl FnOnce(i32, i32) -> (i32, i32)) -> anyhow::Result<()> {
        let p = Self::popup(this, cx, slot).await?;
        let (w, h) = p.window.update(cx, |_, window, cx| p.view.update(cx, |v, cx| v.set(content, hot, scale, window, cx)))?;
        let (w, h) = (w as i32, h as i32);
        let (x, y) = place(w, h);
        win::set_owner(p.hwnd, owner);
        win::move_to(p.hwnd, x, y);
        win::place(p.hwnd, win::Rc { x, y, w, h }); // again: a monitor with another scale has resized it
        win::show(p.hwnd, slot == Slot::Menu);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_list(&mut self, opts: Options, field: win::Rc, scale: f32, owner: isize, row: usize, from: WeakEntity<SettingsView>, cx: &mut Context<Self>) {
        let hot = opts.sel;
        cx.spawn(async move |this, cx| {
            let content = Content::List { opts, row, from: from.clone(), min_w: field.w as f32 };
            let place = move |w: i32, h: i32| {
                let (wa, _) = win::screen_at(field.x + field.w / 2, field.y);
                let gap = (4.0 * scale) as i32;
                let below = field.bottom() + gap;
                let y = if below + h <= wa.bottom() { below } else { (field.y - gap - h).max(wa.y) };
                (field.x.min(wa.right() - w).max(wa.x), y)
            };
            Self::show_popup(&this, cx, Slot::List, content, hot, scale, owner, place).await?;
            // closed again in the meantime
            if from.update(cx, |s, _| s.list_open != Some(row)).unwrap_or(true) {
                this.update(cx, |c, cx| c.close_list(cx))?;
            }
            anyhow::Ok(())
        })
        .detach();
    }

    pub fn close_list(&mut self, cx: &mut Context<Self>) {
        Self::put_away(self.list.clone(), cx);
    }

    fn put_away(p: Option<Shown<PopupView>>, cx: &mut Context<Self>) {
        if let Some(p) = p {
            cx.spawn(async move |_, _| win::hide(p.hwnd)).detach();
        }
    }

    pub fn list_select(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        if let Some(l) = self.list.clone() {
            cx.spawn(async move |_, cx| {
                cx.update(|cx| {
                    l.view.update(cx, |v, cx| {
                        if let Content::List { opts, .. } = &mut v.content {
                            opts.sel = i;
                        }
                        v.hot = i;
                        cx.notify();
                    })
                })
            })
            .detach();
        }
    }

    pub fn open_menu(&mut self, x: i32, y: i32, cx: &mut Context<Self>) {
        Self::put_away(self.sub.clone(), cx);
        let items = menu(&self.cfg, self.gpu.as_ref());
        let owner = self.host.window();
        cx.spawn(async move |this, cx| {
            let (wa, scale) = win::screen_at(x, y);
            let place = move |w: i32, h: i32| {
                let left = if x + w <= wa.right() { x } else { x - w };
                let top = if y + h <= wa.bottom() { y } else { y - h };
                (left.max(wa.x), top.min(wa.bottom() - h).max(wa.y))
            };
            Self::show_popup(&this, cx, Slot::Menu, Content::Menu { items, level: 0 }, None, scale, owner, place).await
        })
        .detach();
    }

    /// Opens the submenu of the entry at `item` of the menu window `from`, or closes the open one
    pub fn show_submenu(&mut self, sub: Option<(Vec<Item>, crate::draw::R)>, from: isize, scale: f32, select: bool, cx: &mut Context<Self>) {
        let Some((items, item)) = sub else {
            if let Some(s) = &self.sub {
                let view = s.view.clone();
                cx.spawn(async move |_, cx| cx.update(|cx| view.update(cx, |v, _| v.hot = None))).detach();
            }
            return Self::put_away(self.sub.clone(), cx);
        };
        cx.spawn(async move |this, cx| {
            let Some(m) = win::bounds(from) else { return Ok(()) };
            let place = move |w: i32, h: i32| {
                let (wa, _) = win::screen_at(m.x + m.w / 2, m.y + item.y as i32);
                let lap = (4.0 * scale) as i32;
                let x = if m.right() - lap + w <= wa.right() { m.right() - lap } else { m.x - w + lap };
                let y = m.y + item.y as i32 - (item.x as i32).min(lap * 2);
                (x, y.min(wa.bottom() - h).max(wa.y))
            };
            Self::show_popup(&this, cx, Slot::Sub, Content::Menu { items, level: 1 }, select.then_some(0), scale, from, place).await
        })
        .detach();
    }

    pub fn submenu(&self) -> Option<Entity<PopupView>> {
        self.sub.as_ref().map(|s| s.view.clone())
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        Self::put_away(self.sub.clone(), cx);
        Self::put_away(self.menu.clone(), cx);
    }

    pub fn menu_act(&mut self, act: Act, cx: &mut Context<Self>) {
        self.close_menu(cx);
        match act {
            // the menu item always shows the window; only F2 toggles it
            Act::Key(Action::OpenSettings) => self.reveal_settings(cx),
            Act::Key(a) => self.host.run(a),
            Act::Flip(sw) => {
                let on = !sw.get(&self.cfg);
                let e = sw.set(&mut self.cfg, on);
                self.apply(e, cx);
            }
            Act::Volume(v) => {
                (self.cfg.volume, self.cfg.mute) = (v, false);
                self.apply(Effect::default(), cx);
            }
            Act::Sub(_) => {}
        }
    }

    // ---- pictures and the self-test

    pub async fn settings_for_test(this: &WeakEntity<Self>, cx: &mut AsyncApp, scale: Option<f32>) -> anyhow::Result<Shown<SettingsView>> {
        let s = Self::settings_window(this, cx, scale).await?;
        Self::measure(&s, cx, (-29000, -29000))?;
        win::show(s.hwnd, false);
        Ok(s)
    }

    #[cfg(feature = "fake-engine")]
    pub fn popups_for_test(&self) -> [Option<Shown<PopupView>>; 3] {
        [self.list.clone(), self.menu.clone(), self.sub.clone()]
    }

    /// One popup with any content, at a fixed scale, far off the screens
    pub async fn popup_for_picture(this: &WeakEntity<Self>, cx: &mut AsyncApp, content: Content, hot: Option<usize>, scale: f32) -> anyhow::Result<isize> {
        Self::show_popup(this, cx, Slot::Menu, content, hot, scale, 0, |_, _| (-25000, -29000)).await?;
        Self::popup(this, cx, Slot::Menu).await.map(|p| p.hwnd)
    }
}

pub fn quit_hooks(ctl: &Entity<Ctl>, cx: &mut App) {
    // Windows is shutting down, or GPUI ends on its own: save, then stop the capture in order
    let weak = ctl.downgrade();
    cx.on_app_quit(move |cx| {
        let host = weak
            .update(cx, |c, _| {
                c.flush();
                c.host.clone()
            })
            .ok();
        async move {
            if let Some(h) = host {
                h.shutdown();
            }
        }
    })
    .detach();
}
