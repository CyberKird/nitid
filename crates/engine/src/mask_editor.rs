//! Frame generation masks (M, MaskEditor.cs): rectangles where no in-between frame is made, the nearest real frame is
//! shown instead (minimap, subtitles, HUD text). Generated frames smear fixed overlays during fast camera moves; there
//! they update at the game's 30 fps, which is what they really do. The automatic "Steady HUD" guessed such areas and was
//! disliked live; a mask drawn once is exact.
//! Editing: M on the preview, drag with the left button to add (up to 8), right-click a rectangle to remove it, M or
//! Escape to finish. Saved as fractions of the picture in Settings::fg_masks ("x,y,w,h;...").

use crate::settings::Settings;

pub const MAX: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn contains(&self, x: f32, y: f32) -> bool {
        self.x <= x && x < self.x + self.w && self.y <= y && y < self.y + self.h
    }
}

#[derive(Default)]
pub struct MaskEditor {
    pub editing: bool,
    rects: Vec<Rect>,
    start: Option<(i32, i32)>,
    drag: Option<Rect>,
}

/// The renderer's mask list for these settings (fractions, x0 y0 x1 y1 per rectangle)
pub fn active(s: &Settings) -> Vec<f32> {
    if s.fg_masks_on { flatten(&parse(&s.fg_masks)) } else { Vec::new() }
}

pub fn parse(s: &str) -> Vec<Rect> {
    s.split(';')
        .filter_map(|p| {
            let v: Vec<f32> = p.split(',').map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
            let [x, y, w, h] = v[..] else { return None };
            (w > 0.0 && h > 0.0).then(|| Rect { x: x.clamp(0.0, 1.0), y: y.clamp(0.0, 1.0), w: w.min(1.0), h: h.min(1.0) })
        })
        .take(MAX)
        .collect()
}

pub fn format(l: &[Rect]) -> String {
    let num = |v: f32| {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    l.iter().map(|r| [r.x, r.y, r.w, r.h].map(num).join(",")).collect::<Vec<_>>().join(";")
}

fn flatten(l: &[Rect]) -> Vec<f32> {
    l.iter().flat_map(|r| [r.x, r.y, r.x + r.w, r.y + r.h]).collect()
}

fn fraction(a: (i32, i32), b: (i32, i32), size: (i32, i32)) -> Rect {
    let f = |v: i32, of: i32| (v as f32 / of.max(1) as f32).clamp(0.0, 1.0);
    let (x0, y0) = (f(a.0.min(b.0), size.0), f(a.1.min(b.1), size.1));
    let (x1, y1) = (f(a.0.max(b.0), size.0), f(a.1.max(b.1), size.1));
    Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
}

/// Mouse positions and `size` are client pixels of the video window. Every method that returns bool says whether the
/// shown rectangles changed.
impl MaskEditor {
    pub fn hint(&self) -> Option<String> {
        self.editing.then(|| {
            format!("Frame generation masks: drag to add, right-click one to remove, M or Esc to finish ({}/{MAX})", self.rects.len())
        })
    }

    /// Starts editing, or ends it and returns the masks to save
    pub fn toggle(&mut self, s: &Settings) -> Option<String> {
        self.editing = !self.editing;
        self.start = None;
        self.drag = None;
        if self.editing {
            self.rects = parse(&s.fg_masks);
            return None;
        }
        Some(format(&self.rects))
    }

    /// (rectangles drawn over the picture, masks frame generation uses) while editing
    pub fn shown(&self, s: &Settings) -> (Vec<f32>, Vec<f32>) {
        let all: Vec<Rect> = self.rects.iter().copied().chain(self.drag).collect();
        (flatten(&all), if s.fg_masks_on { flatten(&self.rects) } else { Vec::new() })
    }

    pub fn left_down(&mut self, at: (i32, i32)) -> bool {
        if self.rects.len() < MAX {
            self.start = Some(at);
        }
        false
    }

    pub fn right_down(&mut self, at: (i32, i32), size: (i32, i32)) -> bool {
        let (x, y) = (at.0 as f32 / size.0.max(1) as f32, at.1 as f32 / size.1.max(1) as f32);
        match self.rects.iter().rposition(|r| r.contains(x, y)) {
            Some(i) => {
                self.rects.remove(i);
                true
            }
            None => false,
        }
    }

    pub fn moved(&mut self, at: (i32, i32), size: (i32, i32)) -> bool {
        let Some(a) = self.start else { return false };
        self.drag = Some(fraction(a, at, size));
        true
    }

    pub fn left_up(&mut self, at: (i32, i32), size: (i32, i32)) -> bool {
        let Some(a) = self.start.take() else { return false };
        self.drag = None;
        let r = fraction(a, at, size);
        if r.w > 0.01 && r.h > 0.01 && self.rects.len() < MAX {
            self.rects.push(r); // a click is not a mask
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_and_save() {
        let s = Settings::default();
        let mut e = MaskEditor::default();
        assert_eq!(e.toggle(&s), None);
        e.left_down((192, 108));
        assert!(e.moved((960, 540), (1920, 1080)));
        assert!(e.left_up((960, 540), (1920, 1080)));
        e.left_down((5, 5));
        e.left_up((6, 6), (1920, 1080));
        assert!(e.hint().unwrap().ends_with("(1/8)"));
        assert_eq!(e.toggle(&s).as_deref(), Some("0.1,0.1,0.4,0.4"));
        assert_eq!(parse("0.1,0.1,0.4,0.4;bad;1,2,3;0,0,0,1").len(), 1);
        e.toggle(&Settings { fg_masks: "0.1,0.1,0.4,0.4".into(), ..s });
        assert!(e.right_down((400, 400), (1920, 1080)));
        assert_eq!(e.toggle(&Settings::default()).as_deref(), Some(""));
    }
}
