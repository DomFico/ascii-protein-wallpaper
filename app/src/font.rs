//! Turns a font file into ready-to-draw characters.

use crate::config::Text;
use protein_engine::{ascii::Shape, GlyphSet, Rgb};
use std::collections::HashMap;

pub struct Face {
    font: fontdue::Font,
    px: f32,
    pub w: usize,
    pub h: usize,
    base: f32,
    cache: HashMap<char, Vec<u8>>,
}

const CLEAN: &str = " .,:;'`\"^-_=+~*/\\|()[]<>!#%@";
/// Thin strokes look dim at small sizes; strengthen them a little.
fn strengthen(a: u8) -> u8 {
    ((a as f32 / 255.0).powf(0.72) * 255.0).round() as u8
}
const RAMP: &str = ".:-=+*#%@";

impl Face {
    pub fn new(name: &str, px: f32, letter: f32, line: f32) -> Result<Face, String> {
        let bytes = std::fs::read(find(name)?).map_err(|e| format!("cannot read font: {e}"))?;
        let font = fontdue::Font::from_bytes(bytes, fontdue::FontSettings { scale: px, ..Default::default() })?;
        let m = font.horizontal_line_metrics(px).ok_or("font has no line sizes")?;
        let w = ((font.metrics('M', px).advance_width * letter).round() as usize).max(2);
        let full = m.ascent - m.descent;
        let h = ((full * line).round() as usize).max(3);
        // Squeeze or stretch evenly above and below the text.
        let base = m.ascent + (h as f32 - full) / 2.0;
        Ok(Face { font, px, w, h, base, cache: HashMap::new() })
    }
    pub fn for_protein(t: &Text, scale: f32) -> Result<Face, String> {
        Face::new(&t.font, t.size * scale, t.letter_spacing, t.line_spacing)
    }

    /// Ink (0-255) for every pixel of this character's cell.
    pub fn glyph(&mut self, c: char) -> &[u8] {
        let (w, h, px, base) = (self.w, self.h, self.px, self.base);
        let font = &self.font;
        self.cache.entry(c).or_insert_with(|| {
            let c = if font.lookup_glyph_index(c) == 0 && c != ' ' { '?' } else { c };
            let (m, bits) = font.rasterize(c, px);
            let mut out = vec![0; w * h];
            let x0 = m.xmin + ((w as f32 - m.advance_width) / 2.0).round() as i32;
            let y0 = base.round() as i32 - m.ymin - m.height as i32;
            for y in 0..m.height as i32 {
                for x in 0..m.width as i32 {
                    let (px, py) = (x + x0, y + y0);
                    if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                        out[py as usize * w + px as usize] = strengthen(bits[(y as usize) * m.width + x as usize]);
                    }
                }
            }
            out
        })
    }

    pub fn glyph_set(&mut self, characters: &str) -> GlyphSet {
        let full: String = (b' '..=b'~').map(char::from).collect();
        let list = match characters {
            "clean" => CLEAN,
            "full" => &full,
            other => other,
        };
        let ramp = match characters {
            "clean" | "full" => RAMP,
            other => other,
        };
        let mut inks: HashMap<u8, Shape> = HashMap::new();
        for c in list.bytes().filter(|b| (b' '..=b'~').contains(b)) {
            let (w, h) = (self.w, self.h);
            let g = self.glyph(c as char);
            let (mut s, mut n) = ([0f32; 6], [0f32; 6]);
            for y in 0..h {
                for x in 0..w {
                    let k = (y * 3 / h) * 2 + (x * 2 / w);
                    s[k] += g[y * w + x] as f32 / 255.0;
                    n[k] += 1.0;
                }
            }
            for k in 0..6 {
                s[k] /= n[k].max(1.0);
            }
            inks.insert(c, s);
        }
        GlyphSet::new(list.as_bytes(), ramp.as_bytes(), |c| inks.get(&c).copied().unwrap_or_default())
    }
}

#[cfg(target_os = "linux")]
fn find(name: &str) -> Result<String, String> {
    let want = if name == "auto" {
        "JetBrains Mono,IBM Plex Mono,Ubuntu Sans Mono,DejaVu Sans Mono,monospace:spacing=100".to_string()
    } else {
        format!("{name},monospace")
    };
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{file}", &want])
        .output()
        .map_err(|e| format!("fc-match is needed to find fonts: {e}"))?;
    let p = String::from_utf8_lossy(&out.stdout).into_owned();
    if p.is_empty() { Err("no monospace font found".into()) } else { Ok(p) }
}

#[cfg(not(target_os = "linux"))]
fn find(name: &str) -> Result<String, String> {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let dirs: Vec<String> = if cfg!(windows) {
        vec![format!("{}\\Fonts", env("SystemRoot")), format!("{}\\Microsoft\\Windows\\Fonts", env("LOCALAPPDATA"))]
    } else {
        let home = format!("{}/Library/Fonts", env("HOME"));
        ["/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "/Library/Fonts", &home].map(String::from).to_vec()
    };
    let plain = |s: &str| s.to_lowercase().replace([' ', '-', '_'], "");
    let usual: &[&str] = if cfg!(windows) { &["CascadiaMono", "consola", "cour"] } else { &["Menlo", "Monaco", "Courier New"] };
    let asked = (name != "auto").then_some(name);
    for want in asked.into_iter().chain(usual.iter().copied()).map(plain) {
        let mut best: Option<std::path::PathBuf> = None;
        for f in dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|f| f.path()) {
            let stem = plain(&f.file_stem().unwrap_or_default().to_string_lossy());
            let font = f.extension().is_some_and(|e| ["ttf", "ttc", "otf"].iter().any(|x| e.eq_ignore_ascii_case(x)));
            // The shortest name that fits is the regular weight.
            if font && (stem == want || stem == format!("{want}regular")) && best.as_ref().is_none_or(|b| f.as_os_str().len() < b.as_os_str().len()) {
                best = Some(f);
            }
        }
        if let Some(f) = best {
            return Ok(f.to_string_lossy().into_owned());
        }
    }
    Err("no monospace font found".into())
}

/// Plain pixel picture: 4 bytes per pixel, blue first (what X11 wants).
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}
impl Canvas {
    pub fn new(w: usize, h: usize, bg: Rgb) -> Canvas {
        let mut c = Canvas { w, h, px: vec![0; w * h * 4] };
        c.fill(0, 0, w, h, bg);
        c
    }
    pub fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, c: Rgb) {
        for yy in y..(y + h).min(self.h) {
            let (a, b) = ((yy * self.w + x.min(self.w)) * 4, (yy * self.w + (x + w).min(self.w)) * 4);
            for p in self.px[a..b].chunks_exact_mut(4) {
                p.copy_from_slice(&[c.2, c.1, c.0, 255]);
            }
        }
    }
    /// Draw one character, replacing whatever was in its cell.
    pub fn put(&mut self, face: &mut Face, x: usize, y: usize, c: char, ink: Rgb, bg: Rgb) {
        let (w, h) = (face.w, face.h);
        let g = face.glyph(c);
        for gy in 0..h.min(self.h.saturating_sub(y)) {
            for gx in 0..w.min(self.w.saturating_sub(x)) {
                let a = g[gy * w + gx] as u32;
                let m = |f: u8, b: u8| ((f as u32 * a + b as u32 * (255 - a) + 127) / 255) as u8;
                let i = ((y + gy) * self.w + x + gx) * 4;
                self.px[i..i + 4].copy_from_slice(&[m(ink.2, bg.2), m(ink.1, bg.1), m(ink.0, bg.0), 255]);
            }
        }
    }
    pub fn text(&mut self, face: &mut Face, x: usize, y: usize, s: &str, ink: Rgb, bg: Rgb) {
        for (i, c) in s.chars().enumerate() {
            self.put(face, x + i * face.w, y, c, ink, bg);
        }
    }
}
