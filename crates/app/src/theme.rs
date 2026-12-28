//! Colours and type of the settings window and the menu: a light faceplate with slide switches, like a 1960s hi-fi.

use crate::draw::{Type, ty};
use std::borrow::Cow;

pub const FAMILY: &str = "Chivo";

pub const BG: u32 = 0xD5D7D3;
/// Closed dropdowns
pub const FIELD: u32 = 0xE9EAE7;
pub const FIELD_HOT: u32 = 0xF4F5F2;
pub const EDGE: u32 = 0x8D918C;
/// The slot of a switch that is off, and the block that slides in it
pub const SLOT: u32 = 0x8E928D;
pub const BLOCK: u32 = 0xF6F7F4;
pub const BLOCK_HOT: u32 = 0xFFFFFF;
pub const RIB: u32 = 0xA9ADA7;
/// The slot when it is on, fader caps, the button
pub const DARK: u32 = 0x2A2C2B;
pub const ON_DARK: u32 = 0xFFFFFF;
pub const ON_DARK_DIM: u32 = 0xBFC2BE;
pub const TEXT: u32 = 0x1A1C1B;
pub const DIM: u32 = 0x515552;
pub const FAINT: u32 = 0x8B8F8B;
pub const LINE: u32 = 0xB4B8B2;
pub const MENU: u32 = 0xE4E6E2;
pub const MENU_EDGE: u32 = 0xA3A7A1;
/// The line through the N of the icon: what is on, and nothing else
pub const ACCENT: u32 = 0xBEFF00;

const REGULAR: f32 = 400.0;
const MEDIUM: f32 = 500.0;
const SEMIBOLD: f32 = 600.0;

pub const TITLE: Type = ty(27.0, SEMIBOLD, 32.0);
pub const HEAD: Type = ty(16.0, SEMIBOLD, 20.0);
pub const ROW: Type = ty(14.5, MEDIUM, 19.0);
pub const HINT: Type = ty(12.5, REGULAR, 16.0);
pub const EDIT: Type = ty(13.5, REGULAR, 18.0);
pub const BUTTON: Type = ty(13.5, MEDIUM, 18.0);
/// Keyboard shortcuts next to a title
pub const KEY: Type = ty(13.0, SEMIBOLD, 19.0);

pub const MENU_TEXT: Type = ty(14.0, REGULAR, 19.0);
pub const MENU_DETAIL: Type = ty(12.5, REGULAR, 16.0);
pub const MENU_HEAD: Type = ty(14.5, SEMIBOLD, 19.0);
pub const MENU_KEY: Type = ty(13.0, SEMIBOLD, 16.0);

/// Bundled font, SIL Open Font License 1.1 (assets/fonts, NOTICE)
pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    macro_rules! ttf {
        ($($n:literal),*) => { vec![$(Cow::Borrowed(include_bytes!(concat!("../assets/fonts/", $n, ".ttf")).as_slice())),*] };
    }
    ttf!("Chivo-Regular", "Chivo-Medium", "Chivo-SemiBold")
}

/// The icon itself, in the size closest to what is asked for (pixels)
pub fn logo(px: f32) -> &'static [u8] {
    match px {
        p if p <= 34.0 => include_bytes!("../assets/logo/32.png"),
        p if p <= 42.0 => include_bytes!("../assets/logo/40.png"),
        p if p <= 52.0 => include_bytes!("../assets/logo/48.png"),
        _ => include_bytes!("../assets/logo/64.png"),
    }
}
