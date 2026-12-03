//! Draws the mesh into a small picture with depth, then into characters.

use crate::ascii::{self, Cell, Frame, GlyphSet, Shape};
use crate::color::{apply_palette, ColorMode, Rgb, Value};
use crate::math::{principal_axes, v3, M3, V3};
use crate::mesh::{self, Mesh, Style, LIGAND};
use crate::model::{Model, MAX_DETAILED};

/// Picture samples per character cell.
const SX: usize = 4;
const SY: usize = 6;

/// What the protein spins about.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Axis {
    /// The screen's upright line, like a turntable.
    #[default]
    Vertical,
    /// The screen's level line, tumbling towards you.
    Horizontal,
    /// The protein's own long (or flat) axis, however it is posed.
    Protein,
}

/// Everything about how the protein should be shown.
#[derive(Clone, PartialEq, Debug)]
pub struct View {
    pub cols: usize,
    pub rows: usize,
    /// Cell size in screen pixels, for correct proportions.
    pub cell: (f32, f32),
    /// Exact size of the drawing area in pixels; the cells may not fill it evenly.
    pub area: (f32, f32),
    /// Where that area starts inside the grid, in pixels. Cells outside it
    /// are drawn too, for example behind a dock.
    pub offset: (f32, f32),
    /// Share of the available height (or width) to fill.
    pub size: f32,
    /// Centre of the protein, as a fraction of the area.
    pub center: (f32, f32),
    /// None lets the engine decide.
    pub style: Option<Style>,
    pub ligands: bool,
    /// Extra turn and tilt in degrees; None tilt = automatic.
    pub yaw: f32,
    pub pitch: Option<f32>,
    pub roll: f32,
    pub axis: Axis,
    pub mode: ColorMode,
    pub palette: Vec<Rgb>,
    /// Used instead when the engine draws a solid surface.
    pub surface_colors: Option<(ColorMode, Vec<Rgb>)>,
    pub ink: Rgb,
    pub background: Rgb,
    /// 0 = no fading with distance, 1 = far side vanishes.
    pub depth_fade: f32,
}

impl View {
    /// Middle of the protein, in cells.
    fn middle(&self) -> (f32, f32) {
        ((self.offset.0 + self.area.0 * self.center.0) / self.cell.0, (self.offset.1 + self.area.1 * self.center.1) / self.cell.1)
    }

    /// Full turn of the protein at this tilt and spin, in radians.
    pub fn orientation(&self, pitch: f32, angle: f32) -> M3 {
        let pose = |spin: f32| M3::from_turn(self.roll.to_radians(), pitch, self.yaw.to_radians() + spin);
        match self.axis {
            Axis::Horizontal => M3::rot_x(angle).mul(&pose(0.0)),
            // An automatic tilt is the camera looking down a little. A tilt
            // chosen by hand belongs to the pose, and turns along with it.
            Axis::Vertical if self.pitch.is_some() => M3::rot_y(angle).mul(&pose(0.0)),
            _ => pose(angle),
        }
    }
}

struct Prepared {
    mesh: Mesh,
    colors: Vec<Rgb>,
    base: M3,
    pitch: f32,
    /// Screen samples per ångström.
    scale: f32,
    radius: f32,
    /// Typical half-depth while turning, for fading.
    depth: f32,
    soft: bool,
    /// A spread of points, for working out the fit again cheaply.
    sample: Vec<V3>,
    auto_pitch: f32,
    count: usize,
    /// Row size the shapes were built for.
    built_for: f32,
    style: Style,
}

pub struct Renderer {
    w: usize,
    h: usize,
    depth: Vec<f32>,
    light: Vec<f32>,
    tag: Vec<u32>,
    shaded: Vec<f32>,
    prep: Option<Prepared>,
    key: Option<View>,
    pub frame: Frame,
    /// Area used by the protein over a full turn: col0, row0, col1, row1.
    pub bounds: (usize, usize, usize, usize),
    dirty: (usize, usize, usize, usize),
    proj: Vec<(V3, f32)>,
}

const FAR: f32 = f32::MAX;
const NONE: u32 = u32::MAX;

impl Default for Renderer {
    fn default() -> Self {
        Renderer {
            w: 0, h: 0,
            depth: vec![], light: vec![], tag: vec![], shaded: vec![],
            prep: None, key: None,
            frame: Frame::default(),
            bounds: (0, 0, 0, 0),
            dirty: (0, 0, 0, 0),
            proj: vec![],
        }
    }
}

impl Renderer {
    /// Forget the current protein; the next `draw` sets up from scratch.
    pub fn reset(&mut self) {
        self.prep = None;
        self.key = None;
    }

    fn prepare(&mut self, m: &Model, v: &View) {
        if self.frame.cols != v.cols || self.frame.rows != v.rows {
            self.frame = Frame::new(v.cols, v.rows);
            (self.w, self.h) = (v.cols * SX, v.rows * SY);
            let n = self.w * self.h;
            self.depth = vec![FAR; n];
            self.light = vec![0.0; n];
            self.tag = vec![NONE; n];
            self.shaded = vec![0.0; n];
            self.dirty = (0, 0, self.w, self.h);
        }
        if let (Some(old), Some(p)) = (&self.key, &mut self.prep) {
            // Only the colours changed: keep the shapes.
            let same = View {
                mode: v.mode, palette: v.palette.clone(), surface_colors: v.surface_colors.clone(), ink: v.ink, background: v.background, depth_fade: v.depth_fade,
                ..old.clone()
            };
            if same == *v {
                p.colors = colors(m, &p.mesh, v, p.soft);
                self.key = Some(v.clone());
                return;
            }
        }

        // Moved, turned or resized: keep the shapes and only refit.
        if let (Some(old), Some(p)) = (&self.key, &self.prep) {
            let same = View {
                size: v.size, center: v.center, yaw: v.yaw, pitch: v.pitch, roll: v.roll, axis: v.axis,
                ..old.clone()
            };
            if same == *v {
                let f = fit(&p.sample, p.auto_pitch, v);
                let close = (f.ang_per_row / p.built_for).ln().abs() < 0.12;
                if close && pick_style(v, f.scale_px, p.count) == p.style {
                    let mut p = self.prep.take().expect("checked above");
                    self.place(&mut p, &f, v);
                    self.prep = Some(p);
                    self.key = Some(v.clone());
                    return;
                }
            }
        }

        let pts = m.positions();
        let center = pts.iter().fold(V3::ZERO, |a, &b| a + b) * (1.0 / pts.len() as f32);
        let (axes, var) = principal_axes(&pts);
        let sd = var.map(f32::sqrt);
        // Flat things (rings, discs) turn like a tilted plate; everything else
        // stands on its long axis so its outline stays full while it turns.
        let flat = sd[2] < 0.72 * sd[1] && sd[1] > 0.75 * sd[0];
        let up = if flat { axes[2] } else { axes[0] };
        let across = if flat { axes[0] } else { axes[1] };
        let base = M3([across, up, across.cross(up)]);
        let auto_pitch = if flat { 48.0 } else { 14.0 };
        let sample: Vec<V3> = pts.iter().step_by((pts.len() / 4000).max(1)).map(|&p| base.apply(p - center)).collect();
        let f = fit(&sample, auto_pitch, v);
        let radius = pts.iter().map(|p| p.dist(center)).fold(1.0, f32::max);
        let style = pick_style(v, f.scale_px, pts.len());
        let mesh = mesh::build(m, &mesh::Options { style, ligands: v.ligands, ang_per_row: f.ang_per_row, center });
        let colors = colors(m, &mesh, v, style == Style::Surface);
        let mut p = Prepared {
            mesh, colors, base, pitch: 0.0, scale: 1.0, radius, depth: 1.0,
            soft: style == Style::Surface,
            sample, auto_pitch, count: pts.len(), built_for: f.ang_per_row, style,
        };
        self.place(&mut p, &f, v);
        self.prep = Some(p);
        self.key = Some(v.clone());
    }

    fn place(&mut self, p: &mut Prepared, f: &Fit, v: &View) {
        p.pitch = f.pitch;
        p.scale = f.scale_px * SY as f32 / v.cell.1;
        p.depth = f.depth.max(1.0);
        let (cx, cy) = v.middle();
        let (hx, hy) = (f.ex * f.scale_px / v.cell.0, f.ey * f.scale_px / v.cell.1);
        let cl = |x: f32, m: usize| x.clamp(0.0, m as f32) as usize;
        self.bounds = (cl(cx - hx, v.cols), cl(cy - hy, v.rows), cl(cx + hx + 1.0, v.cols), cl(cy + hy + 1.0, v.rows));
    }

    /// Tilt now in use, in degrees, including the automatic one.
    pub fn pitch(&self) -> Option<f32> {
        self.prep.as_ref().map(|p| p.pitch.to_degrees())
    }

    /// Draw one frame. `angle` is the spin in radians; `fade` is 0 (hidden) to 1.
    pub fn draw(&mut self, m: &Model, v: &View, glyphs: &GlyphSet, angle: f32, fade: f32) -> &Frame {
        if self.key.as_ref() != Some(v) || self.prep.is_none() {
            self.prepare(m, v);
        }
        let p = self.prep.take().expect("prepared above");
        self.clear();
        self.raster(&p, v, angle);
        self.shade(&p);
        self.to_chars(&p, v, glyphs, fade);
        self.prep = Some(p);
        &self.frame
    }

    fn clear(&mut self) {
        let (x0, y0, x1, y1) = self.dirty;
        for y in y0..y1 {
            let r = y * self.w + x0..y * self.w + x1;
            self.depth[r.clone()].fill(FAR);
            self.light[r.clone()].fill(0.0);
            self.shaded[r.clone()].fill(0.0);
            self.tag[r].fill(NONE);
        }
    }

    fn raster(&mut self, p: &Prepared, v: &View, angle: f32) {
        let rot = v.orientation(p.pitch, angle).mul(&p.base);
        // x correction: samples are not exactly square on screen.
        let sx = (v.cell.1 / SY as f32) / (v.cell.0 / SX as f32);
        let (cx, cy) = v.middle();
        let (cx, cy) = (cx * SX as f32, cy * SY as f32);
        let cam = p.radius * 5.5;
        let key = v3(-0.42, 0.62, 0.66).unit_or(V3::ZERO);
        let project = |q: V3| {
            let k = p.scale * cam / (cam - q.z);
            (v3(cx + q.x * k * sx, cy - q.y * k, -q.z), k)
        };
        let lit = |n: V3| {
            let n = if n.z < 0.0 { -n } else { n };
            // Wrapped light keeps the shadow side soft.
            let d = (n.dot(key) * 0.8 + 0.2).max(0.0);
            0.20 + 0.66 * d + 0.18 * n.z * n.z
        };
        let (w, h) = (self.w as i32, self.h as i32);
        let mut dirty = (w, h, 0, 0);
        let mut grow = |x0: i32, y0: i32, x1: i32, y1: i32| {
            dirty = (dirty.0.min(x0), dirty.1.min(y0), dirty.2.max(x1), dirty.3.max(y1));
        };

        let mut proj = std::mem::take(&mut self.proj);
        proj.clear();
        proj.extend(p.mesh.pos.iter().zip(&p.mesh.nrm).map(|(&q, &n)| (project(rot.apply(q)).0, lit(rot.apply(n)))));
        for (ti, t) in p.mesh.tris.iter().enumerate() {
            let [(a, la), (b, lb), (c, lc)] = t.map(|i| proj[i as usize]);
            let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
            // Back sides of closed ribbons are never seen. End caps face either way.
            if area.abs() < 1e-6 || (area > 0.0 && !p.mesh.is_cap(ti)) {
                continue;
            }
            let x0 = (a.x.min(b.x).min(c.x) - 0.5).ceil().max(0.0) as i32;
            let y0 = (a.y.min(b.y).min(c.y) - 0.5).ceil().max(0.0) as i32;
            let x1 = ((a.x.max(b.x).max(c.x) - 0.5).floor() as i32 + 1).min(w);
            let y1 = ((a.y.max(b.y).max(c.y) - 0.5).floor() as i32 + 1).min(h);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            grow(x0, y0, x1, y1);
            let inv = 1.0 / area;
            let tag = p.mesh.tag[t[0] as usize];
            // Weights of corners b and c change by a fixed amount per sample.
            let (bx, by) = ((c.y - a.y) * inv, (a.x - c.x) * inv);
            let (cx_, cy_) = ((a.y - b.y) * inv, (b.x - a.x) * inv);
            let (dz, dl) = ((b.z - a.z) * bx + (c.z - a.z) * cx_, (lb - la) * bx + (lc - la) * cx_);
            for y in y0..y1 {
                let py = y as f32 + 0.5 - a.y;
                let (mut lo, mut hi) = (x0 as f32 + 0.5 - a.x, x1 as f32 - 0.5 - a.x);
                let (b0, c0) = (py * by, py * cy_);
                // Solve start + slope * x >= 0 for each of the three sides.
                for (start, slope) in [(b0, bx), (c0, cx_), (1.0 - b0 - c0, -bx - cx_)] {
                    if slope > 0.0 {
                        lo = lo.max(-start / slope);
                    } else if slope < 0.0 {
                        hi = hi.min(-start / slope);
                    } else if start < 0.0 {
                        hi = f32::MIN;
                    }
                }
                if lo > hi {
                    continue;
                }
                let xs = ((lo + a.x - 0.5).ceil() as i32).max(x0);
                let xe = ((hi + a.x - 0.5).floor() as i32 + 1).min(x1);
                if xs >= xe {
                    continue;
                }
                let px = xs as f32 + 0.5 - a.x;
                let (wb, wc) = (b0 + bx * px, c0 + cx_ * px);
                let mut z = a.z + (b.z - a.z) * wb + (c.z - a.z) * wc;
                let mut l = la + (lb - la) * wb + (lc - la) * wc;
                for i in (y * w + xs) as usize..(y * w + xe) as usize {
                    if z < self.depth[i] {
                        self.depth[i] = z;
                        self.light[i] = l;
                        self.tag[i] = tag;
                    }
                    z += dz;
                    l += dl;
                }
            }
        }
        self.proj = proj;

        // Nearest first, so hidden balls are skipped cheaply.
        let mut order: Vec<(V3, f32, &mesh::Ball)> = p.mesh.balls.iter().map(|b| {
            let (c, k) = project(rot.apply(b.pos));
            (c, k, b)
        }).collect();
        order.sort_unstable_by(|a, b| a.0.z.total_cmp(&b.0.z));
        for (c, k, ball) in order {
            let (ry, rx) = (ball.r * k, ball.r * k * sx);
            let x0 = (c.x - rx - 0.5).ceil().max(0.0) as i32;
            let y0 = (c.y - ry - 0.5).ceil().max(0.0) as i32;
            let x1 = ((c.x + rx - 0.5).floor() as i32 + 1).min(w);
            let y1 = ((c.y + ry - 0.5).floor() as i32 + 1).min(h);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            grow(x0, y0, x1, y1);
            for y in y0..y1 {
                let ny = (y as f32 + 0.5 - c.y) / ry;
                for x in x0..x1 {
                    let i = (y * w + x) as usize;
                    if c.z - ball.r >= self.depth[i] {
                        continue;
                    }
                    let nx = (x as f32 + 0.5 - c.x) / rx;
                    let d = nx * nx + ny * ny;
                    if d > 1.0 {
                        continue;
                    }
                    let nz = (1.0 - d).sqrt();
                    let z = c.z - nz * ball.r;
                    if z < self.depth[i] {
                        self.depth[i] = z;
                        self.light[i] = lit(v3(nx, -ny, nz));
                        self.tag[i] = ball.tag;
                    }
                }
            }
        }
        self.dirty = if dirty.0 >= dirty.2 {
            (0, 0, 0, 0)
        } else {
            (dirty.0 as usize, dirty.1 as usize, dirty.2 as usize, dirty.3 as usize)
        };
    }

    /// Dark gaps where one part passes in front of another, and soft shadow in
    /// the folds. This is what makes overlaps readable at text resolution.
    fn shade(&mut self, p: &Prepared) {
        let (x0, y0, x1, y1) = self.dirty;
        let (w, h) = (self.w as i32, self.h as i32);
        let (near_gap, range) = if p.soft { (13.0, 22.0) } else { (3.2, 9.0) };
        const RING: [(i32, i32); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)];
        for y in y0..y1 {
            for x in x0..x1 {
                let i = y * self.w + x;
                let z = self.depth[i];
                if z == FAR {
                    continue;
                }
                let at = |dx: i32, dy: i32| {
                    let (a, b) = (x as i32 + dx, y as i32 + dy);
                    if a < 0 || b < 0 || a >= w || b >= h { FAR } else { self.depth[(b * w + a) as usize] }
                };
                let (mut gap, mut occ) = (false, 0.0);
                for (dx, dy) in RING {
                    gap |= z - at(dx * 2, dy) > near_gap;
                    let d = z - at(dx * 6, dy * 4);
                    if d > 0.6 {
                        occ += (d / range).min(1.0);
                    }
                }
                let mut l = self.light[i] * (1.0 - 0.55 * occ / 8.0);
                if gap {
                    l *= if p.soft { 0.3 } else { 0.10 };
                }
                self.shaded[i] = l.clamp(0.0, 1.0);
            }
        }
    }

    fn to_chars(&mut self, p: &Prepared, v: &View, glyphs: &GlyphSet, fade: f32) {
        let (x0, y0, x1, y1) = self.dirty;
        let (c0, r0, c1, r1) = (x0 / SX, y0 / SY, x1.div_ceil(SX), y1.div_ceil(SY));
        let prev = std::mem::replace(&mut self.frame, Frame::new(v.cols, v.rows));
        if fade <= 0.01 {
            return;
        }
        // Steady front and back distances: protein spans about +-0.85 radius.
        let (znear, zfar) = (-0.8 * p.depth, 0.8 * p.depth);
        let bg = v.background;
        let light_bg = bg.0 as u32 + bg.1 as u32 + bg.2 as u32 > 380;
        for row in r0..r1.min(v.rows) {
            for col in c0..c1.min(v.cols) {
                let mut s: Shape = [0.0; 6];
                let mut n = 0u32;
                let (mut near, mut tag) = (FAR, NONE);
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                let mut zsum = 0.0;
                for sy in 0..SY {
                    let base = (row * SY + sy) * self.w + col * SX;
                    for sx in 0..SX {
                        let i = base + sx;
                        let t = self.tag[i];
                        if t == NONE {
                            continue;
                        }
                        s[(sy * 3 / SY) * 2 + sx / 2] += self.shaded[i];
                        // Only the nearest object colours the cell, so colours stay clean.
                        if self.depth[i] < near {
                            near = self.depth[i];
                            tag = t;
                        }
                        let c = p.colors[t as usize];
                        r += c.0 as u32;
                        g += c.1 as u32;
                        b += c.2 as u32;
                        zsum += self.depth[i];
                        n += 1;
                    }
                }
                if n < 3 {
                    continue;
                }
                s.iter_mut().for_each(|x| *x /= (SX * SY / 6) as f32);
                let mean = s.iter().sum::<f32>() / 6.0 * (SX * SY) as f32 / n as f32;
                // 0 at the front, 1 at the back. Far parts get lighter characters too.
                let far = ((zsum / n as f32 - znear) / (zfar - znear)).clamp(0.0, 1.0);
                s.iter_mut().for_each(|x| *x *= 1.0 - 0.55 * v.depth_fade * far);
                // Brightness curve: leaves room for sparse characters in shadow.
                s.iter_mut().for_each(|x| *x = x.clamp(0.0, 1.0).powf(0.95));
                ascii::sharpen(&mut s);
                let i = row * v.cols + col;
                let ch = glyphs.pick(&s, prev.cells.get(i).map_or(b' ', |c| c.ch));
                if ch == b' ' {
                    continue;
                }
                let avg = Rgb((r / n) as u8, (g / n) as u8, (b / n) as u8);
                let col_rgb = p.colors[tag as usize].mix(avg, 0.4);
                let k = (1.0 - v.depth_fade * far.powf(0.8)) * (0.72 + 0.5 * mean).min(1.1);
                let mut rgb = v.background.mix(col_rgb.mix(Rgb(255, 255, 255), if light_bg { 0.0 } else { (k - 0.9).max(0.0) * 0.9 }), (k * fade).clamp(0.0, 1.0));
                // Coarse steps mean fewer cells change each frame.
                rgb = Rgb(rgb.0 & 0xfc, rgb.1 & 0xfc, rgb.2 & 0xfc);
                self.frame.cells[i] = Cell { ch, rgb };
            }
        }
    }
}

struct Fit {
    pitch: f32,
    ex: f32,
    ey: f32,
    depth: f32,
    scale_px: f32,
    ang_per_row: f32,
}

/// Half-width and half-height over a whole turn.
fn reach(sample: &[V3], at: impl Fn(f32) -> M3) -> (f32, f32) {
    let (mut xs, mut ys) = (vec![], vec![]);
    for k in 0..12 {
        let turn = at(k as f32 * 0.5236);
        for &q in sample {
            let s = turn.apply(q);
            xs.push(s.x.abs());
            ys.push(s.y.abs());
        }
    }
    // Ignore the last 1% so one loose tail does not shrink everything.
    let pct = |v: &mut Vec<f32>| {
        let i = ((v.len() - 1) as f32 * 0.992) as usize;
        *v.select_nth_unstable_by(i, |a, b| a.total_cmp(b)).1 + 3.0
    };
    (pct(&mut xs), pct(&mut ys))
}

/// Scale and framing. The scale always comes from the automatic pose, so
/// turning or tilting the protein never zooms it.
fn fit(sample: &[V3], auto_pitch: f32, v: &View) -> Fit {
    let (fx, fy) = reach(sample, |a| M3::from_turn(0.0, auto_pitch.to_radians(), a));
    let px = |n: f32, e: f32| n * v.size * 0.5 / e;
    // Tiny peptides should not become giant: never fit anything under 19 Å.
    let scale_px = px(v.area.1, fy.max(19.0)).min(px(v.area.0 * 0.96, fx));
    let pitch = v.pitch.unwrap_or(auto_pitch).to_radians();
    let (ex, ey) = reach(sample, |a| v.orientation(pitch, a));
    Fit { pitch, ex, ey, depth: fx, scale_px, ang_per_row: v.cell.1 / scale_px }
}

/// Ribbons or solid? Judged at normal zoom and normal text size, so changing
/// either one never changes the kind of picture.
fn pick_style(v: &View, scale_px: f32, count: usize) -> Style {
    let row = v.area.1 / 112.0;
    let ang_per_row = row / (scale_px / v.size * 0.74);
    // Too big to show atom by atom.
    let wanted = v.style.filter(|s| !matches!(s, Style::Spheres | Style::Sticks) || count <= MAX_DETAILED);
    wanted.unwrap_or(if ang_per_row > 2.2 || count > 9_000 { Style::Surface } else { Style::Cartoon })
}

fn colors(m: &Model, mesh: &Mesh, v: &View, solid: bool) -> Vec<Rgb> {
    let (want, palette) = match &v.surface_colors {
        Some((mode, palette)) if solid => (*mode, palette),
        _ => (v.mode, &v.palette),
    };
    let mode = if want.applies(m) { want } else { ColorMode::Mono };
    let palette: &[Rgb] = if mode == want { palette } else { &[] };
    let mono = mode == ColorMode::Mono;
    mesh.tags
        .iter()
        .map(|&(inst, chain, res)| {
            if inst == LIGAND {
                // Bright but not glaring.
                return v.background.mix(v.ink, 0.8);
            }
            let value = mode.value(m, inst as usize, &m.chains[chain as usize].residues[res as usize]);
            match value {
                Value::None if mono => palette.first().copied().unwrap_or(v.ink),
                val => apply_palette(val, palette, v.ink),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn turning_and_detail_never_zoom() {
        let rod: Vec<V3> = (0..200).map(|i| v3((i % 7) as f32, i as f32 - 100.0, (i % 5) as f32)).collect();
        let view = |pitch, yaw, roll, cell: f32| View {
            cols: 100, rows: 50, cell: (cell * 0.5, cell), area: (2560.0, 1440.0), offset: (0.0, 0.0), size: 0.74, center: (0.5, 0.5),
            style: None, ligands: true, yaw, pitch, roll, axis: Axis::Vertical, mode: ColorMode::Mono, palette: vec![], surface_colors: None,
            ink: Rgb(0, 0, 0), background: Rgb(0, 0, 0), depth_fade: 0.5,
        };
        // Once posed by hand, it turns about the screen's upright line.
        let v = view(Some(70.0), 20.0, 35.0, 12.0);
        for q in [v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.3, 0.5, 0.8)] {
            let y = v.orientation(70f32.to_radians(), 0.0).apply(q).y;
            assert!((v.orientation(70f32.to_radians(), 2.0).apply(q).y - y).abs() < 1e-4);
        }
        let want = fit(&rod, 14.0, &view(None, 0.0, 0.0, 12.0)).scale_px;
        for pitch in [-90.0, -45.0, 0.0, 30.0, 90.0] {
            for turn in [0.0, 70.0, 180.0] {
                for cell in [8.0, 17.0] {
                    assert_eq!(fit(&rod, 14.0, &view(Some(pitch), turn, turn, cell)).scale_px, want);
                }
            }
        }
    }
}
