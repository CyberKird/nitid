//! Looks (Looks.cs, class Looks): presets, .cube files and their folders. The picture pass is render/look.rs.

use crate::settings::{LOOK_LUT, LOOK_NAMES, LOOK_OFF, Settings, data_dir};
use crate::util::exe_dir;
use anyhow::{Context, bail, ensure};
use std::path::{Path, PathBuf};

pub const FAITHFUL: i32 = 1;
pub const DEBAND: i32 = 2;

/// .cube files: a "luts" folder next to the exe, then the data folder's luts
fn lut_dirs() -> [PathBuf; 2] {
    [exe_dir().join("luts"), data_dir().join("luts")]
}

pub fn lut_files() -> Vec<String> {
    let mut list: Vec<String> = lut_dirs()
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.to_lowercase().ends_with(".cube"))
        .collect();
    list.sort_by_key(|n| n.to_uppercase());
    list.dedup_by_key(|n| n.to_uppercase());
    list
}

pub fn lut_path(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.chars().any(|c| c < ' ' || "\"<>|:*?\\/".contains(c)) {
        return None; // a bare file name only
    }
    lut_dirs().iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// U: Off -> Faithful+ -> Deband -> LUT (only when a .cube file exists) -> Off
pub fn cycle(s: &mut Settings) {
    let mut next = (s.look + 1) % LOOK_NAMES.len() as i32;
    if next == LOOK_LUT && lut_path(&s.look_lut).is_none() {
        match lut_files().into_iter().next() {
            Some(f) => s.look_lut = f,
            None => next = LOOK_OFF,
        }
    }
    s.look = next;
}

pub fn label(s: &Settings) -> String {
    if s.look == LOOK_OFF {
        return "off".into();
    }
    let amount = (s.look_amount * 100.0).round_ties_even();
    if s.look == LOOK_LUT {
        let stem = Path::new(&s.look_lut).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return format!("LUT {stem} {amount}%");
    }
    format!("{} {amount}%", LOOK_NAMES[s.look.clamp(0, LOOK_NAMES.len() as i32 - 1) as usize])
}

/// Adobe/Resolve .cube 3D LUT: LUT_3D_SIZE N, optional DOMAIN_MIN/DOMAIN_MAX, N^3 lines "r g b" with red changing fastest
#[derive(Debug)]
pub struct Cube {
    pub n: usize,
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    pub data: Vec<f32>,
}

impl Cube {
    pub fn load(path: &Path) -> anyhow::Result<Cube> {
        Self::parse(&String::from_utf8_lossy(&std::fs::read(path)?))
    }

    pub fn parse(text: &str) -> anyhow::Result<Cube> {
        let mut c = Cube { n: 0, lo: [0.0; 3], hi: [1.0; 3], data: Vec::new() };
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            let three = |p: &[&str]| -> anyhow::Result<[f32; 3]> {
                let v = |i: usize| p[i].parse::<f32>().with_context(|| format!("bad line: {line}"));
                Ok([v(0)?, v(1)?, v(2)?])
            };
            if line.starts_with(char::is_alphabetic) {
                match parts[0] {
                    "LUT_3D_SIZE" => c.n = parts.get(1).context("LUT_3D_SIZE missing or out of range")?.parse()?,
                    "LUT_1D_SIZE" => bail!("1D LUTs are not supported"),
                    "DOMAIN_MIN" if parts.len() >= 4 => c.lo = three(&parts[1..])?,
                    "DOMAIN_MAX" if parts.len() >= 4 => c.hi = three(&parts[1..])?,
                    _ => {}
                }
                continue;
            }
            ensure!(parts.len() >= 3, "bad line: {line}");
            c.data.extend(three(&parts)?);
        }
        ensure!((2..=129).contains(&c.n), "LUT_3D_SIZE missing or out of range");
        let want = c.n * c.n * c.n;
        ensure!(c.data.len() == want * 3, "expected {want} entries, found {}", c.data.len() / 3);
        ensure!((0..3).all(|k| c.hi[k] > c.lo[k]), "bad DOMAIN_MIN/MAX");
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_files() {
        let body = "0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let c = Cube::parse(&format!("TITLE \"x\"\n# c\nLUT_3D_SIZE 2\nDOMAIN_MAX 2 2 2\n{body}")).unwrap();
        assert_eq!((c.n, c.hi, c.data.len()), (2, [2.0; 3], 24));
        assert!(Cube::parse(body).is_err());
        assert!(Cube::parse(&format!("LUT_3D_SIZE 3\n{body}")).is_err());
        assert!(Cube::parse("LUT_1D_SIZE 2\n").is_err());
    }

    #[test]
    fn only_bare_names() {
        assert!(lut_path("..\\x.cube").is_none());
        assert!(lut_path("C:x.cube").is_none());
    }
}
