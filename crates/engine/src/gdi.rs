//! GDI+ (the same text and PNG code the C# app used through System.Drawing): the overlay card and the self-tests' PNGs.

use crate::util::wide;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Once, OnceLock};
use windows::Win32::Graphics::GdiPlus::*;
use windows::core::{GUID, PCWSTR};

const PARGB32: i32 = 0xE200B;
const ARGB32: i32 = 0x26200A;
// Theme.Bg, Theme.Edge and Theme.Text with the card's alpha, then the dimmer body text
const CARD: u32 = argb(226, 22, 22, 24);
const BORDER: u32 = argb(200, 62, 62, 68);
const HEAD: u32 = argb(255, 236, 236, 238);
const BODY: u32 = argb(255, 188, 188, 194);
// Buttons: the main one light, the others like the card; then the same under the mouse
const MAIN: [u32; 2] = [argb(255, 222, 222, 225), argb(255, 255, 255, 255)];
const MAIN_TEXT: u32 = argb(255, 22, 22, 24);
const OTHER: [u32; 2] = [argb(255, 44, 44, 49), argb(255, 66, 66, 72)];
const PNG: GUID = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);

fn startup() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
        let mut token = 0;
        GdiplusStartup(&mut token, &input, null_mut());
    });
}

fn family(name: &str) -> Option<*mut GpFontFamily> {
    let mut f = null_mut();
    unsafe { GdipCreateFontFamilyFromName(PCWSTR(wide(name).as_ptr()), null_mut(), &mut f) };
    (!f.is_null()).then_some(f)
}

/// (regular, semibold) family names: Segoe UI Variable where Windows has it
fn families() -> &'static (String, String) {
    static F: OnceLock<(String, String)> = OnceLock::new();
    F.get_or_init(|| {
        let has = |n: &str| {
            family(n).is_some_and(|f| unsafe {
                GdipDeleteFontFamily(f);
                true
            })
        };
        let pick = |l: &[&str], or: &str| l.iter().find(|n| has(n)).unwrap_or(&or).to_string();
        let text = pick(&["Segoe UI Variable Text"], "Segoe UI");
        let semi = pick(&["Segoe UI Variable Text Semibold", "Segoe UI Semibold"], &text);
        (text, semi)
    })
}

struct Font(*mut GpFont);
impl Font {
    /// Pixel-sized: text and boxes always grow together with the window's scale
    fn new(semibold: bool, px: f32) -> Font {
        let (text, semi) = families();
        let style = if semibold && semi == text { FontStyleBold.0 } else { FontStyleRegular.0 };
        let mut font = null_mut();
        if let Some(f) = family(if semibold { semi } else { text }) {
            unsafe {
                GdipCreateFont(f, px, style, UnitPixel, &mut font);
                GdipDeleteFontFamily(f);
            }
        }
        Font(font)
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        unsafe { GdipDeleteFont(self.0) };
    }
}

/// A premultiplied B8G8R8A8 picture
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u8>,
    /// Where the buttons are in it (x, y, w, h)
    pub buttons: Vec<[i32; 4]>,
}

/// Something to click at the bottom of a card
#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub label: String,
    /// the longest label it will have: its size does not change with the text
    pub longest: &'static str,
    pub main: bool,
    pub hot: bool,
}

struct Canvas {
    bmp: *mut GpBitmap,
    g: *mut GpGraphics,
}
impl Canvas {
    fn new(w: i32, h: i32, format: i32) -> Canvas {
        let (mut bmp, mut g) = (null_mut(), null_mut());
        unsafe {
            GdipCreateBitmapFromScan0(w, h, 0, format, None, &mut bmp);
            GdipGetImageGraphicsContext(bmp.cast(), &mut g);
        }
        Canvas { bmp, g }
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.g);
            GdipDisposeImage(self.bmp.cast());
        }
    }
}

const fn argb(a: u32, r: u32, g: u32, b: u32) -> u32 {
    a << 24 | r << 16 | g << 8 | b
}

/// The overlay card (Renderer.OverlayImage). Look: the settings window's theme, a rounded dark card, first line semibold,
/// the rest dimmer. s: the window's scale. center: a status message (bigger), else stats and tips.
pub fn overlay_card(text: &str, s: f32, center: bool, buttons: &[Button]) -> Image {
    startup();
    let (head, body) = text.split_once('\n').unwrap_or((text, ""));
    let (head, body) = (wide(head), wide(body));
    let has_body = body.len() > 1;
    let pick = |c: f32, t: f32| if center { c } else { t };
    let f_head = Font::new(true, pick(18.0, 14.0) * s);
    let f_body = Font::new(false, pick(14.5, 13.0) * s);
    let max_w = (pick(500.0, 980.0) * s) as i32;
    let (pad_x, pad_y, gap) = ((pick(26.0, 16.0) * s) as i32, (pick(22.0, 13.0) * s) as i32, (pick(8.0, 5.0) * s) as i32);
    unsafe {
        let (mut generic, mut fmt) = (null_mut(), null_mut());
        GdipStringFormatGetGenericDefault(&mut generic);
        GdipCloneStringFormat(generic, &mut fmt);
        GdipSetStringFormatTrimming(fmt, StringTrimmingWord);
        let measure = |t: &[u16], font: &Font| {
            let probe = Canvas::new(1, 1, ARGB32);
            GdipSetTextRenderingHint(probe.g, TextRenderingHintAntiAliasGridFit);
            let area = RectF { X: 0.0, Y: 0.0, Width: max_w as f32, Height: 999999.0 };
            let (mut b, mut chars, mut lines) = (RectF::default(), 0, 0);
            GdipMeasureString(probe.g, PCWSTR(t.as_ptr()), t.len() as i32 - 1, font.0, &area, fmt, &mut b, &mut chars, &mut lines);
            (b.Width, b.Height)
        };
        let hs = measure(&head, &f_head);
        let bs = if has_body { measure(&body, &f_body) } else { (0.0, 0.0) };
        // the buttons in a row below the text
        let (bh, apart, inner) = ((36.0 * s) as i32, (10.0 * s) as i32, (18.0 * s) as i32);
        let lead = (3.0 * s) as i32; // GDI+ starts a text a little to the right
        let wide_to: Vec<i32> = buttons
            .iter()
            .map(|b| [b.label.as_str(), b.longest].iter().map(|t| measure(&wide(t), &f_body).0.ceil() as i32).max().unwrap_or(0) + 2 * inner)
            .collect();
        let row = wide_to.iter().sum::<i32>() + apart * (buttons.len() as i32 - 1).max(0) + lead;
        let foot = if buttons.is_empty() { 0 } else { (18.0 * s) as i32 + bh };
        let tw = (hs.0.max(bs.0).ceil() as i32).max(row);
        let w = tw + 2 * pad_x;
        let h = (hs.1 + if has_body { gap as f32 + bs.1 } else { 0.0 }).ceil() as i32 + foot + 2 * pad_y;

        let c = Canvas::new(w, h, PARGB32);
        GdipGraphicsClear(c.g, 0x00FF_FFFF);
        GdipSetSmoothingMode(c.g, SmoothingModeAntiAlias);
        let path = round_rect(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0, pick(14.0, 10.0) * s);
        let mut brush = null_mut();
        GdipCreateSolidFill(CARD, &mut brush);
        GdipFillPath(c.g, brush.cast(), path);
        GdipDeleteBrush(brush.cast());
        let mut pen = null_mut();
        GdipCreatePen1(BORDER, 1.0, UnitWorld, &mut pen);
        GdipDrawPath(c.g, pen, path);
        GdipDeletePen(pen);
        GdipDeletePath(path);
        GdipSetTextRenderingHint(c.g, TextRenderingHintAntiAliasGridFit);
        let draw = |t: &[u16], font: &Font, color: u32, y: f32, height: f32| {
            let mut brush = null_mut();
            GdipCreateSolidFill(color, &mut brush);
            let area = RectF { X: pad_x as f32, Y: y, Width: (tw + 1) as f32, Height: height + 1.0 };
            GdipDrawString(c.g, PCWSTR(t.as_ptr()), t.len() as i32 - 1, font.0, &area, fmt, brush.cast());
            GdipDeleteBrush(brush.cast());
        };
        draw(&head, &f_head, HEAD, pad_y as f32, hs.1);
        if has_body {
            draw(&body, &f_body, BODY, pad_y as f32 + hs.1 + gap as f32, bs.1);
        }
        let mut places = Vec::new();
        let mut x = pad_x + lead;
        GdipSetStringFormatAlign(fmt, StringAlignmentCenter);
        GdipSetStringFormatLineAlign(fmt, StringAlignmentCenter);
        for (b, bw) in buttons.iter().zip(&wide_to) {
            let y = h - pad_y - bh;
            let (fills, ink) = if b.main { (MAIN, MAIN_TEXT) } else { (OTHER, HEAD) };
            let path = round_rect(x as f32 + 0.5, y as f32 + 0.5, *bw as f32 - 1.0, bh as f32 - 1.0, 8.0 * s);
            let (mut fill, mut text) = (null_mut(), null_mut());
            GdipCreateSolidFill(fills[b.hot as usize], &mut fill);
            GdipFillPath(c.g, fill.cast(), path);
            GdipDeleteBrush(fill.cast());
            if !b.main {
                let mut pen = null_mut();
                GdipCreatePen1(BORDER, 1.0, UnitWorld, &mut pen);
                GdipDrawPath(c.g, pen, path);
                GdipDeletePen(pen);
            }
            GdipDeletePath(path);
            let label = wide(&b.label);
            GdipCreateSolidFill(ink, &mut text);
            let area = RectF { X: x as f32, Y: y as f32, Width: *bw as f32, Height: bh as f32 };
            GdipDrawString(c.g, PCWSTR(label.as_ptr()), label.len() as i32 - 1, f_body.0, &area, fmt, text.cast());
            GdipDeleteBrush(text.cast());
            places.push([x, y, *bw, bh]);
            x += bw + apart;
        }
        GdipDeleteStringFormat(fmt);

        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut d = BitmapData::default();
        let area = Rect { X: 0, Y: 0, Width: w, Height: h };
        GdipFlush(c.g, FlushIntentionSync);
        if GdipBitmapLockBits(c.bmp, &area, ImageLockModeRead.0 as u32, PARGB32, &mut d) == Ok {
            for (y, row) in px.chunks_exact_mut(w as usize * 4).enumerate() {
                let src = d.Scan0.cast::<u8>().offset(y as isize * d.Stride as isize);
                std::ptr::copy_nonoverlapping(src, row.as_mut_ptr(), row.len());
            }
            GdipBitmapUnlockBits(c.bmp, &mut d);
        }
        Image { w, h, px, buttons: places }
    }
}

unsafe fn round_rect(x: f32, y: f32, w: f32, h: f32, rad: f32) -> *mut GpPath {
    let mut p = null_mut();
    let d = (rad * 2.0).min(w.min(h));
    let (r, b) = (x + w, y + h);
    unsafe {
        GdipCreatePath(FillModeAlternate, &mut p);
        GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(p, r - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(p, r - d, b - d, d, d, 0.0, 90.0);
        GdipAddPathArc(p, x, b - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(p);
    }
    p
}

/// Writes B8G8R8A8 pixels as a PNG
pub fn save_png(w: i32, h: i32, bgra: &[u8], path: &Path) -> bool {
    assert_eq!(bgra.len(), (w * h * 4) as usize);
    startup();
    unsafe {
        let mut bmp = null_mut();
        GdipCreateBitmapFromScan0(w, h, w * 4, ARGB32, Some(bgra.as_ptr()), &mut bmp);
        let r = GdipSaveImageToFile(bmp.cast(), PCWSTR(wide(&path.to_string_lossy()).as_ptr()), &PNG, std::ptr::null());
        GdipDisposeImage(bmp.cast());
        r == Ok
    }
}
