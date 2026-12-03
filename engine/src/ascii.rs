//! Chooses characters. Each one is matched by *where its ink is*, so edges
//! come out as / \ | _ and flat areas come out as an even texture.

use crate::color::Rgb;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cell {
    pub ch: u8,
    pub rgb: Rgb,
}
pub const BLANK: Cell = Cell { ch: b' ', rgb: Rgb(0, 0, 0) };

#[derive(Clone, Default)]
pub struct Frame {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Cell>,
}
impl Frame {
    pub fn new(cols: usize, rows: usize) -> Frame {
        Frame { cols, rows, cells: vec![BLANK; cols * rows] }
    }
}

/// Ink in each of six areas of the cell: 2 across, 3 down.
pub type Shape = [f32; 6];

pub struct GlyphSet {
    glyphs: Vec<(u8, Shape)>,
    /// Best glyph for every coarse shape, so lookups are instant.
    table: Vec<u8>,
    /// Even-textured characters for flat areas, lightest first.
    ramp: Vec<(f32, u8)>,
}
const LEVELS: usize = 7;

impl GlyphSet {
    /// `ink(ch)` gives the ink in each area, measured from the real font.
    pub fn new(chars: &[u8], ramp: &[u8], ink: impl Fn(u8) -> Shape) -> GlyphSet {
        let mut glyphs: Vec<(u8, Shape)> = chars.iter().filter(|c| c.is_ascii_graphic() || **c == b' ').map(|&c| (c, ink(c))).collect();
        if !glyphs.iter().any(|g| g.0 == b' ') {
            glyphs.push((b' ', [0.0; 6]));
        }
        // Scale each area so its inkiest character counts as "full".
        let mut max = [1e-6f32; 6];
        for (_, s) in &glyphs {
            for i in 0..6 {
                max[i] = max[i].max(s[i]);
            }
        }
        for (_, s) in &mut glyphs {
            for i in 0..6 {
                s[i] /= max[i];
            }
        }
        let mut ramp: Vec<(f32, u8)> = ramp
            .iter()
            .filter(|c| c.is_ascii_graphic())
            .map(|&c| (ink(c).iter().sum::<f32>(), c))
            .collect();
        ramp.sort_by(|a, b| a.0.total_cmp(&b.0));
        let top = ramp.last().map_or(1.0, |r| r.0).max(1e-6);
        ramp.iter_mut().for_each(|r| r.0 /= top);
        let mut set = GlyphSet { glyphs, table: vec![], ramp };
        let n = LEVELS.pow(6);
        set.table = (0..n)
            .map(|mut k| {
                let mut s = [0.0; 6];
                for v in &mut s {
                    *v = (k % LEVELS) as f32 / (LEVELS - 1) as f32;
                    k /= LEVELS;
                }
                set.search(&s)
            })
            .collect();
        set
    }

    fn search(&self, s: &Shape) -> u8 {
        let mut best = (f32::MAX, 0);
        for (i, g) in self.glyphs.iter().enumerate() {
            let d = dist(s, &g.1);
            if d < best.0 {
                best = (d, i);
            }
        }
        best.1 as u8
    }

    /// Best character for this shape. `prev` is kept unless the new one is
    /// clearly better, which stops flicker as the protein turns.
    pub fn pick(&self, s: &Shape, prev: u8) -> u8 {
        let (lo, hi) = s.iter().fold((f32::MAX, 0f32), |a, &v| (a.0.min(v), a.1.max(v)));
        if hi - lo < 0.14 + 0.16 * hi && !self.ramp.is_empty() {
            let mean = s.iter().sum::<f32>() / 6.0;
            let n = self.ramp.len();
            // Even steps of brightness, with slack around the current one.
            let x = mean.clamp(0.0, 1.0) * n as f32;
            if let Some(i) = self.ramp.iter().position(|r| r.1 == prev) {
                if x > i as f32 - 0.2 && x < i as f32 + 1.2 {
                    return prev;
                }
            }
            return self.ramp[(x as usize).min(n - 1)].1;
        }
        let mut k = 0;
        for v in s.iter().rev() {
            k = k * LEVELS + (v.clamp(0.0, 1.0) * (LEVELS - 1) as f32 + 0.5) as usize;
        }
        let (ch, shape) = &self.glyphs[self.table[k] as usize];
        if *ch != prev && prev != b' ' {
            if let Some((_, old)) = self.glyphs.iter().find(|g| g.0 == prev) {
                if dist(s, old) < dist(s, shape) * 1.25 + 0.012 {
                    return prev;
                }
            }
        }
        *ch
    }
}

fn dist(a: &Shape, b: &Shape) -> f32 {
    // Total brightness matters as well as layout, or flat areas turn blotchy.
    let (mut d, mut sum) = (0.0, 0.0);
    for i in 0..6 {
        let e = a[i] - b[i];
        d += e * e;
        sum += e;
    }
    d + 0.35 * sum * sum / 6.0
}

/// Push each area away from its neighbours so edges read crisply.
pub fn sharpen(s: &mut Shape) {
    let max = s.iter().fold(0f32, |a, &b| a.max(b));
    if max > 1e-4 {
        for v in s.iter_mut() {
            *v = (*v / max).powf(1.6) * max;
        }
    }
}
