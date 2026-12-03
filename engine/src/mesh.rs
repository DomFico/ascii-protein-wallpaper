//! Builds the 3D shapes: ribbons for normal proteins, soft balls for huge ones.

use crate::math::{v3, V3};
use crate::model::{Chain, Model, Residue, Ss};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Cartoon,
    Surface,
    Trace,
    /// Every atom as a ball.
    Spheres,
    /// Every bond as a rod.
    Sticks,
}

pub struct Ball {
    pub pos: V3,
    pub r: f32,
    pub tag: u32,
}

/// `tag` says which colour a vertex gets; see `tags`.
#[derive(Default)]
pub struct Mesh {
    pub pos: Vec<V3>,
    pub nrm: Vec<V3>,
    pub tag: Vec<u32>,
    pub tris: Vec<[u32; 3]>,
    /// Ranges of `tris` that are end caps, in order.
    caps: Vec<(u32, u32)>,
    pub balls: Vec<Ball>,
    /// (instance, chain, residue) for each tag. Ligands use `LIGAND`.
    pub tags: Vec<(u32, u32, u32)>,
}
impl Mesh {
    pub fn is_cap(&self, tri: usize) -> bool {
        let i = self.caps.partition_point(|c| c.1 as usize <= tri);
        self.caps.get(i).is_some_and(|c| c.0 as usize <= tri)
    }
}
pub const LIGAND: u32 = u32::MAX;

pub struct Options {
    pub style: Style,
    pub ligands: bool,
    /// How many ångströms one text row covers; thin parts are fattened to stay visible.
    pub ang_per_row: f32,
    pub center: V3,
}

pub fn build(m: &Model, o: &Options) -> Mesh {
    let mut mesh = Mesh::default();
    let n = m.residue_count();
    let (steps, sides) = match n {
        0..=400 => (6, 8),
        401..=2500 => (4, 6),
        2501..=9000 => (3, 6),
        _ => (2, 4),
    };
    if o.style == Style::Surface {
        surface(m, o, &mut mesh);
    } else if matches!(o.style, Style::Spheres | Style::Sticks) {
        atoms(m, o, &mut mesh);
    } else {
        for (ii, inst) in m.instances.iter().enumerate() {
            let ch = &m.chains[inst.chain as usize];
            let mut start = 0;
            let len = ch.residues.len();
            for i in 1..=len {
                if i == len || ch.residues[i].gap_before {
                    ribbon(m, ii as u32, ch, start, i, steps, sides, o, &mut mesh);
                    start = i;
                }
            }
        }
    }
    if o.ligands && o.style != Style::Surface {
        let tag = mesh.tags.len() as u32;
        mesh.tags.push((LIGAND, 0, 0));
        let r = if o.style == Style::Spheres { 1.7 } else { (0.55 * o.ang_per_row).clamp(0.85, 2.0) };
        mesh.balls.extend(m.ligands.iter().map(|&p| Ball { pos: p - o.center, r, tag }));
    }
    mesh
}

fn atoms(m: &Model, o: &Options, mesh: &mut Mesh) {
    let rod = (0.36 * o.ang_per_row).clamp(0.28, 0.9);
    let sides = if m.residue_count() > 1500 { 4 } else { 6 };
    for (ii, inst) in m.instances.iter().enumerate() {
        let ch = &m.chains[inst.chain as usize];
        let place = |p: V3| inst.xform.apply(p) - o.center;
        for (i, res) in ch.residues.iter().enumerate() {
            let tag = mesh.tags.len() as u32;
            mesh.tags.push((ii as u32, inst.chain, i as u32));
            for &(p, r) in &res.atoms {
                let r = if o.style == Style::Spheres { r.max(0.6 * o.ang_per_row) } else { rod };
                mesh.balls.push(Ball { pos: place(p), r, tag });
            }
            if o.style == Style::Spheres {
                continue;
            }
            // Atoms this close are joined; the next residue is at most one bond away.
            for (k, a) in res.atoms.iter().enumerate() {
                for b in res.atoms[k + 1..].iter().filter(|b| a.0.dist(b.0) < 1.95) {
                    tube(mesh, place(a.0), place(b.0), rod, sides, tag);
                }
            }
            let link = ch.residues.get(i + 1).filter(|n| !n.gap_before).and_then(|n| {
                let pairs = res.atoms.iter().flat_map(|a| n.atoms.iter().map(move |b| (a.0, b.0)));
                pairs.min_by(|x, y| x.0.dist(x.1).total_cmp(&y.0.dist(y.1))).filter(|p| p.0.dist(p.1) < 1.75)
            });
            if let Some((a, b)) = link {
                tube(mesh, place(a), place(b), rod, sides, tag);
            }
        }
    }
}

fn tube(mesh: &mut Mesh, a: V3, b: V3, r: f32, sides: u32, tag: u32) {
    let tan = (b - a).unit_or(v3(0.0, 0.0, 1.0));
    let side = tan.any_perp();
    let up = tan.cross(side);
    let first = mesh.pos.len() as u32;
    for end in [a, b] {
        for q in 0..sides {
            let (sn, cs) = (std::f32::consts::TAU * q as f32 / sides as f32).sin_cos();
            let n = side * cs + up * sn;
            mesh.pos.push(end + n * r);
            mesh.nrm.push(n);
            mesh.tag.push(tag);
        }
    }
    for q in 0..sides {
        let (a0, a1) = (first + q, first + (q + 1) % sides);
        mesh.tris.push([a0, a1, a0 + sides]);
        mesh.tris.push([a1, a1 + sides, a0 + sides]);
    }
}

/// How far along a strand's arrowhead this point is, 0 to 1. The head starts at
/// the last residue but one and its tip is one residue past the end.
fn arrow(res: &[Residue], i: usize, t: f32) -> Option<f32> {
    let strand = |j: usize| res.get(j).is_some_and(|r| r.ss == Ss::Strand);
    if !strand(i) || strand(i + 2) && strand(i + 1) {
        return None;
    }
    if strand(i + 1) {
        return Some(if i + 2 < res.len() { t * 0.5 } else { t });
    }
    Some(0.5 + t * 0.5)
}

fn surface(m: &Model, o: &Options, mesh: &mut Mesh) {
    // Merge neighbouring residues along the chain so huge shells stay cheap.
    let total = m.residue_count();
    let step = total.div_ceil(45_000).max(1);
    let r = (5.2 + 1.1 * (step as f32 - 1.0)).max(1.15 * o.ang_per_row);
    for (ii, inst) in m.instances.iter().enumerate() {
        let ch = &m.chains[inst.chain as usize];
        for (k, group) in ch.residues.chunks(step).enumerate() {
            let sum = group.iter().fold(V3::ZERO, |a, b| a + b.pos);
            let tag = mesh.tags.len() as u32;
            mesh.tags.push((ii as u32, inst.chain, (k * step) as u32));
            mesh.balls.push(Ball { pos: inst.xform.apply(sum * (1.0 / group.len() as f32)) - o.center, r, tag });
        }
    }
}

/// Half-width and half-thickness of the ribbon.
fn profile(ss: Ss, o: &Options) -> (f32, f32) {
    let thin = (0.34 * o.ang_per_row).clamp(0.36, 1.1);
    if o.style == Style::Trace {
        return (thin * 1.2, thin * 1.2);
    }
    let fat = thin.max(0.36);
    match ss {
        Ss::Helix => (1.5f32.max(fat), 0.36f32.max(fat * 0.7)),
        Ss::Strand => (1.35f32.max(fat), 0.36f32.max(fat * 0.7)),
        Ss::Coil => (fat, fat),
        Ss::Nucleic => (1.7f32.max(fat), 0.8f32.max(fat)),
    }
}

#[allow(clippy::too_many_arguments)]
fn ribbon(
    m: &Model, inst: u32, ch: &Chain, a: usize, b: usize, steps: usize, sides: usize, o: &Options, mesh: &mut Mesh,
) {
    let n = b - a;
    if n < 2 {
        return;
    }
    let x = &m.instances[inst as usize].xform;
    let chain = m.instances[inst as usize].chain;
    let res: &[Residue] = &ch.residues[a..b];
    let raw: Vec<V3> = res.iter().map(|r| x.apply(r.pos) - o.center).collect();

    // Strands zig-zag in reality; iron them flat so arrows look clean.
    let mut pts = raw.clone();
    let mut guides: Vec<V3> = res.iter().map(|r| x.r.apply(r.guide)).collect();
    for i in 1..n - 1 {
        if res[i].ss == Ss::Strand || ch.nucleic {
            pts[i] = raw[i - 1] * 0.25 + raw[i] * 0.5 + raw[i + 1] * 0.25;
        }
    }
    // Make neighbouring guides agree in sign, then smooth them.
    for i in 1..n {
        if guides[i].dot(guides[i - 1]) < 0.0 {
            guides[i] = -guides[i];
        }
    }
    for _ in 0..2 {
        let g = guides.clone();
        for i in 1..n - 1 {
            if res[i].ss != Ss::Helix {
                guides[i] = g[i - 1] + g[i] * 2.0 + g[i + 1];
            }
        }
    }

    let at = |i: isize| -> V3 {
        if i < 0 {
            pts[0] * 2.0 - pts[1]
        } else if i as usize >= n {
            pts[n - 1] * 2.0 - pts[n - 2]
        } else {
            pts[i as usize]
        }
    };
    let base_tag = mesh.tags.len() as u32;
    mesh.tags.extend((a..b).map(|r| (inst, chain, r as u32)));

    // Short rods pointing at the bases turn a backbone into a ladder.
    if ch.nucleic && o.style == Style::Cartoon {
        for (i, r) in res.iter().enumerate() {
            let g = x.r.apply(r.guide);
            for k in 1..=4 {
                mesh.balls.push(Ball { pos: raw[i] + g * (k as f32 * 1.5), r: 0.8f32.max(0.4 * o.ang_per_row), tag: base_tag + i as u32 });
            }
        }
    }

    let rings = (n - 1) * steps + 1;
    let first = mesh.pos.len() as u32;
    let mut prev_side = V3::ZERO;
    for k in 0..rings {
        let i = (k / steps).min(n - 2);
        let t = (k - i * steps) as f32 / steps as f32;
        let (p0, p1, p2, p3) = (at(i as isize - 1), at(i as isize), at(i as isize + 1), at(i as isize + 2));
        let (t2, t3) = (t * t, t * t * t);
        let p = (p1 * 2.0 + (p2 - p0) * t + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * t2 + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * t3) * 0.5;
        let d = ((p2 - p0) + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * (2.0 * t) + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * (3.0 * t2)) * 0.5;
        let tan = d.unit_or(v3(0.0, 0.0, 1.0));
        let g = guides[i] * (1.0 - t) + guides[i + 1] * t;
        let fallback = if prev_side == V3::ZERO { tan.any_perp() } else { prev_side };
        let mut side = (g - tan * g.dot(tan)).unit_or(fallback);
        if prev_side != V3::ZERO && side.dot(prev_side) < 0.0 {
            side = -side;
        }
        prev_side = side;
        let up = tan.cross(side);

        let (w0, h0) = profile(res[i].ss, o);
        let (w1, h1) = profile(res[i + 1].ss, o);
        let s = t * t * (3.0 - 2.0 * t);
        let (mut w, h) = (w0 + (w1 - w0) * s, h0 + (h1 - h0) * s);
        let head = arrow(res, i, t).filter(|_| o.style == Style::Cartoon);
        if let Some(u) = head {
            w = 2.3 * (1.0 - u) + w1.min(profile(Ss::Coil, o).0) * u;
        }
        let tag = base_tag + if t < 0.5 || head.is_some() { i } else { i + 1 } as u32;
        for q in 0..sides {
            let (sn, cs) = (std::f32::consts::TAU * q as f32 / sides as f32).sin_cos();
            mesh.pos.push(p + side * (cs * w) + up * (sn * h));
            mesh.nrm.push((side * (cs / w) + up * (sn / h)).unit_or(up));
            mesh.tag.push(tag);
        }
    }
    let s = sides as u32;
    for k in 0..rings as u32 - 1 {
        for q in 0..s {
            let (a0, a1) = (first + k * s + q, first + k * s + (q + 1) % s);
            mesh.tris.push([a0, a1, a0 + s]);
            mesh.tris.push([a1, a1 + s, a0 + s]);
        }
    }
    // Close both ends.
    let cap0 = mesh.tris.len() as u32;
    for ring in [first, first + (rings as u32 - 1) * s] {
        for q in 1..s - 1 {
            mesh.tris.push([ring, ring + q, ring + q + 1]);
        }
    }
    mesh.caps.push((cap0, mesh.tris.len() as u32));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_strand_has_one_arrowhead() {
        let make = |s: &str| -> Vec<Residue> {
            s.chars().map(|c| Residue {
                pos: V3::ZERO, guide: V3::ZERO, aa: b'A', ss: if c == 'E' { Ss::Strand } else { Ss::Coil },
                rsa: 0.0, b: 0.0, along: 0.0, gap_before: false, atoms: vec![],
            }).collect()
        };
        for (s, want) in [("--EEEEE--", 1), ("--EEEEE", 1), ("EEE-EEEE--", 2), ("-----", 0)] {
            let res = make(s);
            // A head begins wherever the value starts again from zero.
            let starts = (0..res.len() - 1).filter(|&i| arrow(&res, i, 0.0) == Some(0.0)).count();
            assert_eq!(starts, want, "{s}");
        }
    }
}
