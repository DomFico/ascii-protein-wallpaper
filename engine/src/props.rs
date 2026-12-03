//! Per-residue properties worked out from the coordinates.

use crate::math::{v3, Xform, V3};
use crate::model::{Chain, Instance, Raw, Ss};
use std::collections::HashMap;

/// Kyte-Doolittle hydropathy scaled to 0 (likes water) .. 1 (avoids water).
pub fn hydrophobicity(aa: u8) -> Option<f32> {
    let kd: f32 = match aa {
        b'I' => 4.5, b'V' => 4.2, b'L' => 3.8, b'F' => 2.8, b'C' | b'U' => 2.5, b'M' => 1.9, b'A' => 1.8,
        b'G' => -0.4, b'T' => -0.7, b'S' => -0.8, b'W' => -0.9, b'Y' => -1.3, b'P' => -1.6, b'H' => -3.2,
        b'E' | b'Q' | b'D' | b'N' => -3.5, b'K' => -3.9, b'R' => -4.5,
        _ => return None,
    };
    Some((kd + 4.5) / 9.0)
}

/// Largest possible exposed area per residue, theoretical values
/// (Tien et al. 2013, PLoS ONE 8:e80635).
fn max_asa(aa: u8) -> f32 {
    match aa {
        b'A' => 129.0, b'R' => 274.0, b'N' => 195.0, b'D' => 193.0, b'C' | b'U' => 167.0, b'Q' => 225.0,
        b'E' => 223.0, b'G' => 104.0, b'H' => 224.0, b'I' => 197.0, b'L' => 201.0, b'K' => 236.0, b'M' => 224.0,
        b'F' => 240.0, b'P' => 159.0, b'S' => 155.0, b'T' => 172.0, b'W' => 285.0, b'Y' => 263.0, b'V' => 174.0,
        _ => 200.0,
    }
}

struct Grid {
    size: f32,
    cells: HashMap<(i32, i32, i32), Vec<u32>>,
}
impl Grid {
    fn new(pts: impl Iterator<Item = V3>, size: f32) -> Grid {
        let mut cells: HashMap<_, Vec<u32>> = HashMap::new();
        for (i, p) in pts.enumerate() {
            cells.entry(Self::key(p, size)).or_default().push(i as u32);
        }
        Grid { size, cells }
    }
    fn key(p: V3, s: f32) -> (i32, i32, i32) {
        ((p.x / s).floor() as i32, (p.y / s).floor() as i32, (p.z / s).floor() as i32)
    }
    fn near(&self, p: V3, mut f: impl FnMut(u32)) {
        let (x, y, z) = Self::key(p, self.size);
        for i in x - 1..=x + 1 {
            for j in y - 1..=y + 1 {
                for k in z - 1..=z + 1 {
                    if let Some(c) = self.cells.get(&(i, j, k)) {
                        c.iter().for_each(|&a| f(a));
                    }
                }
            }
        }
    }
}

const PROBE: f32 = 1.4;
const DOTS: usize = 64;

/// Relative solvent-accessible surface area by the Shrake-Rupley method.
/// Chains are measured inside the full assembly, so buried interfaces count as buried.
pub fn fill_rsa(chains: &mut [Chain], raws: &[Vec<Raw>], instances: &[Instance]) {
    let heavy: Vec<usize> = raws.iter().map(|c| c.iter().map(|r| r.atoms.len()).sum()).collect();
    let assembly_atoms: usize = instances.iter().map(|i| heavy[i.chain as usize]).sum();
    let deposited: usize = heavy.iter().sum();
    if deposited > 600_000 {
        return fill_rsa_rough(chains);
    }
    let use_assembly = assembly_atoms <= 600_000;

    // Frame in which each chain is measured: its first copy in the assembly.
    let mut home: Vec<Option<Xform>> = vec![None; chains.len()];
    let mut atoms: Vec<(V3, f32)> = Vec::new();
    if use_assembly {
        for inst in instances {
            let c = inst.chain as usize;
            home[c].get_or_insert(inst.xform);
            atoms.extend(raws[c].iter().flat_map(|r| r.atoms.iter().map(|&(p, rad)| (inst.xform.apply(p), rad + PROBE))));
        }
    }
    for c in 0..chains.len() {
        if home[c].is_none() {
            home[c] = Some(Xform::ID);
            atoms.extend(raws[c].iter().flat_map(|r| r.atoms.iter().map(|&(p, rad)| (p, rad + PROBE))));
        }
    }
    let grid = Grid::new(atoms.iter().map(|a| a.0), 6.6);
    let dots: Vec<V3> = (0..DOTS)
        .map(|i| {
            let y = 1.0 - (2.0 * i as f32 + 1.0) / DOTS as f32;
            let r = (1.0 - y * y).sqrt();
            let (s, c) = (i as f32 * 2.399_963).sin_cos();
            v3(r * c, y, r * s)
        })
        .collect();

    let mut jobs: Vec<(&mut f32, &Raw, Xform, u8)> = vec![];
    for (ci, ch) in chains.iter_mut().enumerate() {
        for (res, raw) in ch.residues.iter_mut().zip(&raws[ci]) {
            jobs.push((&mut res.rsa, raw, home[ci].unwrap(), res.aa));
        }
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8);
    let size = jobs.len().div_ceil(threads).max(1);
    let (atoms, grid, dots) = (&atoms, &grid, &dots);
    std::thread::scope(|s| {
        for chunk in jobs.chunks_mut(size) {
            s.spawn(move || {
                let mut near: Vec<(V3, f32)> = vec![];
                for (out, raw, x, aa) in chunk {
                    let mut area = 0.0;
                    for &(p0, rad) in &raw.atoms {
                        let (p, r) = (x.apply(p0), rad + PROBE);
                        near.clear();
                        grid.near(p, |j| {
                            let (q, rq) = atoms[j as usize];
                            let d = q.dist(p);
                            if d > 1e-3 && d < r + rq {
                                near.push((q, rq));
                            }
                        });
                        near.sort_by(|a, b| a.0.dist(p).total_cmp(&b.0.dist(p)));
                        let open = dots.iter().filter(|&&d| {
                            let s = p + d * r;
                            !near.iter().any(|&(q, rq)| { let e = s - q; e.dot(e) < rq * rq })
                        }).count();
                        area += 4.0 * std::f32::consts::PI * r * r * open as f32 / DOTS as f32;
                    }
                    **out = (area / max_asa(*aa)).min(1.0);
                }
            });
        }
    });
}

/// Crowding estimate for giant structures: few neighbours means exposed.
fn fill_rsa_rough(chains: &mut [Chain]) {
    let pts: Vec<V3> = chains.iter().flat_map(|c| c.residues.iter().map(|r| r.pos)).collect();
    let grid = Grid::new(pts.iter().copied(), 10.0);
    for c in chains {
        for r in &mut c.residues {
            let mut n = 0;
            grid.near(r.pos, |j| n += (pts[j as usize].dist(r.pos) < 10.0) as u32);
            r.rsa = (1.0 - (n as f32 - 8.0) / 24.0).clamp(0.0, 1.0);
        }
    }
}

/// Secondary structure from backbone hydrogen bonds (a compact form of the
/// Kabsch-Sander method). Used only when the file does not say.
pub fn assign_ss(raw: &[Raw]) -> Vec<Ss> {
    let n = raw.len();
    let mut ss = vec![Ss::Coil; n];
    let cas: Vec<V3> = raw.iter().map(|r| r.ca.unwrap()).collect();
    let linked = |i: usize| i > 0 && cas[i].dist(cas[i - 1]) < 4.6;
    let grid = Grid::new(cas.iter().copied(), 9.0);
    // bond.contains((a, d)): C=O of residue a accepts from N-H of residue d.
    let mut bond = std::collections::HashSet::new();
    for d in 1..n {
        if !linked(d) || raw[d].resn == "PRO" {
            continue;
        }
        let (Some(nn), Some(pc), Some(po)) = (raw[d].n, raw[d - 1].c, raw[d - 1].o) else { continue };
        let h = nn + (pc - po).unit_or(V3::ZERO);
        grid.near(cas[d], |a| {
            let a = a as usize;
            if a + 1 == d || a == d {
                return;
            }
            let (Some(c), Some(o)) = (raw[a].c, raw[a].o) else { return };
            let e = 27.9 * (1.0 / o.dist(nn) + 1.0 / c.dist(h) - 1.0 / o.dist(h) - 1.0 / c.dist(nn));
            if e < -0.5 {
                bond.insert((a, d));
            }
        });
    }
    let hb = |a: usize, d: usize| bond.contains(&(a, d));
    // Strands: bridge patterns between residues i and j.
    for i in 1..n.saturating_sub(1) {
        grid.near(cas[i], |j| {
            let j = j as usize;
            if j < i + 3 || j + 1 >= n || cas[i].dist(cas[j]) > 7.0 {
                return;
            }
            let par = (hb(i - 1, j) && hb(j, i + 1)) || (hb(j - 1, i) && hb(i, j + 1));
            let anti = (hb(i, j) && hb(j, i)) || (hb(i - 1, j + 1) && hb(j - 1, i + 1));
            if par || anti {
                ss[i] = Ss::Strand;
                ss[j] = Ss::Strand;
            }
        });
    }
    for i in 1..n.saturating_sub(1) {
        if ss[i] == Ss::Coil && ss[i - 1] == Ss::Strand && ss[i + 1] == Ss::Strand {
            ss[i] = Ss::Strand;
        }
    }
    for i in 1..n.saturating_sub(4) {
        if hb(i - 1, i + 3) && hb(i, i + 4) {
            ss[i..i + 4].fill(Ss::Helix);
        }
    }
    ss
}
