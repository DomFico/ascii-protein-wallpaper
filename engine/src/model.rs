//! The structure as the rest of the engine sees it.

use crate::cif::{Atom, Cif};
use crate::math::{Xform, V3};
use crate::props;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Bump when the cached form changes or when property maths changes.
pub const CACHE_VERSION: u32 = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Ss {
    Coil,
    Helix,
    Strand,
    Nucleic,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Residue {
    /// Alpha carbon (or phosphate-side atom for DNA/RNA).
    pub pos: V3,
    /// Direction of the backbone C=O; sets which way a ribbon faces.
    pub guide: V3,
    pub aa: u8,
    pub ss: Ss,
    /// Relative solvent-accessible surface area, 0..1.
    pub rsa: f32,
    pub b: f32,
    /// How far along the chain, 0..1.
    pub along: f32,
    /// True when there is a gap between this residue and the one before it.
    pub gap_before: bool,
    /// Heavy atoms and their radii. Left out of structures above `MAX_DETAILED`.
    pub atoms: Vec<(V3, f32)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chain {
    pub id: String,
    pub nucleic: bool,
    pub residues: Vec<Residue>,
}

/// One copy of a chain in the assembly.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Instance {
    pub chain: u32,
    pub xform: Xform,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LigandAtom {
    pub pos: V3,
    pub instance_of: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Info {
    pub accession: String,
    pub name: String,
    pub organism: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub info: Info,
    pub chains: Vec<Chain>,
    pub instances: Vec<Instance>,
    pub ligands: Vec<V3>,
    /// B-factor column holds pLDDT confidence scores.
    pub has_plddt: bool,
    /// Something the user may want to know ("showing part of it", ...).
    pub note: Option<String>,
}

/// All heavy atoms of one residue, only alive while loading.
pub struct Raw {
    pub aa: u8,
    pub resn: String,
    pub seq: i32,
    pub n: Option<V3>,
    pub ca: Option<V3>,
    pub c: Option<V3>,
    pub o: Option<V3>,
    pub b: f32,
    pub atoms: Vec<(V3, f32)>,
}

/// Structures with more residues than this are never drawn atom by atom.
pub const MAX_DETAILED: usize = 9_000;
const MAX_RESIDUES: usize = 400_000;
const MAX_ASSEMBLY_RESIDUES: usize = 600_000;
/// Bound molecules worth showing: pigments, hemes, energy carriers. Everything
/// else (lipids, detergents, buffer) is mostly clutter.
const SHOW_LIGANDS: &[&str] = &[
    "HEM", "HEC", "HEA", "HEB", "CLA", "CHL", "BCL", "BCB", "BPB", "BPH", "PHO", "RET", "BCR", "SPO", "RG1", "LUT",
    "ATP", "ADP", "AMP", "GTP", "GDP", "GNP", "GSP", "ANP", "AGS", "NAD", "NAP", "NDP", "FAD", "FMN", "PLP", "COA",
    "ACO", "SAM", "SAH", "CMP", "B12", "SF4", "BLA", "CYC", "PEB", "STI", "TA1",
];

pub fn aa_code(resn: &str) -> Option<u8> {
    Some(match resn {
        "ALA" => b'A', "ARG" => b'R', "ASN" => b'N', "ASP" => b'D', "CYS" => b'C', "GLN" => b'Q', "GLU" => b'E',
        "GLY" => b'G', "HIS" => b'H', "ILE" => b'I', "LEU" => b'L', "LYS" => b'K', "MET" | "MSE" => b'M',
        "PHE" => b'F', "PRO" => b'P', "SER" | "SEP" => b'S', "THR" | "TPO" => b'T', "TRP" => b'W',
        "TYR" | "PTR" => b'Y', "VAL" => b'V', "SEC" => b'U', "PYL" => b'K',
        _ => return None,
    })
}

impl Model {
    pub fn from_cif(text: &str, accession: &str) -> Result<Model, String> {
        let mut order: Vec<&str> = vec![];
        let mut raws: HashMap<&str, Vec<Raw>> = HashMap::new();
        let mut auth: HashMap<&str, &str> = HashMap::new();
        let mut last: (&str, &str, &str, &str) = ("", "", "", "");
        let mut lig: Vec<(&str, &str, V3)> = vec![];
        let mut lig_sizes: HashMap<(&str, &str), usize> = HashMap::new();
        let mut n_res = 0usize;
        let mut truncated = false;

        let cif = Cif::parse(text, |a: Atom| {
            if a.element == "H" || a.element == "D" {
                return;
            }
            // Parts without a sequence number are ligands and waters.
            if a.seq == "." || a.seq == "?" {
                if a.het && SHOW_LIGANDS.contains(&a.resn) && lig.len() < 60_000 {
                    lig.push((a.chain, a.auth_seq, a.pos));
                    *lig_sizes.entry((a.chain, a.auth_seq)).or_default() += 1;
                }
                return;
            }
            let key = (a.chain, a.seq, a.auth_seq, a.ins);
            let list = match raws.entry(a.chain) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    order.push(a.chain);
                    auth.insert(a.chain, a.auth_chain);
                    e.insert(vec![])
                }
            };
            if key != last {
                if n_res >= MAX_RESIDUES {
                    truncated = true;
                    return;
                }
                last = key;
                n_res += 1;
                list.push(Raw {
                    aa: aa_code(a.resn).unwrap_or(b'X'),
                    resn: a.resn.to_string(),
                    seq: a.seq.parse().unwrap_or(0),
                    n: None, ca: None, c: None, o: None,
                    b: a.b,
                    atoms: vec![],
                });
            }
            let Some(r) = list.last_mut() else { return };
            // Alternate positions: keep only the first version of each atom.
            let name = a.name;
            let first = |slot: &mut Option<V3>| if slot.is_none() { *slot = Some(a.pos); true } else { false };
            let fresh = match name {
                "N" => first(&mut r.n),
                "CA" => { let f = first(&mut r.ca); if f { r.b = a.b } f }
                "C" => first(&mut r.c),
                "O" => first(&mut r.o),
                // DNA/RNA: trace C4', point towards the pairing edge of the base.
                "C4'" | "C4*" => first(&mut r.ca),
                "N1" if matches!(a.resn, "A" | "G" | "DA" | "DG") => first(&mut r.o),
                "N3" if matches!(a.resn, "C" | "U" | "T" | "DC" | "DT" | "DU") => first(&mut r.o),
                _ => true,
            };
            let rad = match a.element { "C" => 1.80, "N" => 1.64, "O" => 1.46, "S" | "SE" => 1.77, "P" => 1.85, _ => 1.7 };
            // Near-duplicate test drops alternate side-chain positions.
            if fresh && r.atoms.len() < 40 && !r.atoms.iter().any(|(p, _)| p.dist(a.pos) < 0.7) {
                r.atoms.push((a.pos, rad));
            }
        });

        let mut note = truncated.then(|| "very large: showing part of it".to_string());
        let file_ss = read_ss(&cif);
        let has_file_ss = !file_ss.is_empty();
        let mut chains = vec![];
        let mut kept_raw = vec![];
        let mut chain_idx: HashMap<&str, u32> = HashMap::new();

        for id in order {
            let mut raw = raws.remove(id).unwrap_or_default();
            raw.retain(|r| r.ca.is_some());
            if raw.len() < 2 {
                continue;
            }
            // Amino acids always have backbone N; nucleotides never do under that name.
            let nuc = raw.iter().filter(|r| is_nucleotide(&r.resn)).count() * 2 > raw.len();
            let max_gap = if nuc { 8.5 } else { 4.6 };
            let len = raw.len().max(2) as f32 - 1.0;
            let mut ss: Vec<Ss> = if nuc {
                vec![Ss::Nucleic; raw.len()]
            } else if has_file_ss {
                raw.iter().map(|r| file_ss.get(id).map_or(Ss::Coil, |v| lookup(v, r.seq))).collect()
            } else {
                props::assign_ss(&raw)
            };
            drop_short(&mut ss);
            let residues = raw
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let pos = r.ca.unwrap();
                    let guide = match (nuc, r.c, r.o) {
                        (true, _, Some(o)) => o - pos,
                        (false, Some(c), Some(o)) => o - c,
                        _ => curvature(&raw, i),
                    };
                    Residue {
                        pos,
                        guide: guide.unit_or(V3::ZERO),
                        aa: if nuc { b'n' } else { r.aa },
                        ss: ss[i],
                        rsa: 0.0,
                        b: r.b,
                        along: i as f32 / len,
                        gap_before: i == 0 || raw[i - 1].ca.unwrap().dist(pos) > max_gap,
                        atoms: vec![],
                    }
                })
                .collect();
            chain_idx.insert(id, chains.len() as u32);
            chains.push(Chain { id: auth.get(id).unwrap_or(&id).to_string(), nucleic: nuc, residues });
            kept_raw.push(raw);
        }
        if chains.is_empty() {
            return Err("no protein or nucleic acid chain in this entry".into());
        }

        let big_lig = |c: &str, s: &str| lig_sizes.get(&(c, s)).copied().unwrap_or(0) >= 4;
        let mut instances = vec![];
        let mut ligands = vec![];
        let mut total = 0;
        for (x, ids) in cif.assembly() {
            let add: usize = ids.iter().filter_map(|i| chain_idx.get(i)).map(|&c| chains[c as usize].residues.len()).sum();
            if total + add > MAX_ASSEMBLY_RESIDUES && total > 0 {
                note = Some("very large: showing part of it".into());
                break;
            }
            total += add;
            for id in &ids {
                if let Some(&chain) = chain_idx.get(id) {
                    instances.push(Instance { chain, xform: x });
                }
            }
            if ligands.len() < 60_000 {
                ligands.extend(lig.iter().filter(|(c, s, _)| ids.contains(c) && big_lig(c, s)).map(|l| x.apply(l.2)));
            }
        }
        if instances.is_empty() {
            instances = (0..chains.len() as u32).map(|chain| Instance { chain, xform: Xform::ID }).collect();
            ligands = lig.iter().filter(|(c, s, _)| big_lig(c, s)).map(|l| l.2).collect();
        }

        props::fill_rsa(&mut chains, &kept_raw, &instances);
        if total.max(chains.iter().map(|c| c.residues.len()).sum()) <= MAX_DETAILED {
            for (c, raw) in chains.iter_mut().zip(kept_raw) {
                for (r, from) in c.residues.iter_mut().zip(raw) {
                    r.atoms = from.atoms;
                }
            }
        }

        let has_plddt = (0..cif.rows("_ma_qa_metric")).any(|r| cif.get("_ma_qa_metric", r, "name").eq_ignore_ascii_case("pLDDT"))
            || (accession.starts_with("AF-") && cif.rows("_ma_qa_metric") > 0);
        Ok(Model { info: read_info(&cif, accession), chains, instances, ligands, has_plddt, note })
    }

    pub fn residue_count(&self) -> usize {
        self.instances.iter().map(|i| self.chains[i.chain as usize].residues.len()).sum()
    }

    /// Every residue position in the full assembly.
    pub fn positions(&self) -> Vec<V3> {
        self.instances
            .iter()
            .flat_map(|i| self.chains[i.chain as usize].residues.iter().map(move |r| i.xform.apply(r.pos)))
            .collect()
    }
}

fn is_nucleotide(r: &str) -> bool {
    matches!(r, "A" | "C" | "G" | "U" | "T" | "I" | "DA" | "DC" | "DG" | "DT" | "DU" | "DI" | "PSU" | "5MU" | "5MC" | "7MG" | "2MG" | "H2U" | "OMC" | "OMG" | "1MA" | "YYG" | "M2G" | "OMU" | "A2M")
}

fn curvature(raw: &[Raw], i: usize) -> V3 {
    if i == 0 || i + 1 >= raw.len() {
        return V3::ZERO;
    }
    let (a, b, c) = (raw[i - 1].ca.unwrap(), raw[i].ca.unwrap(), raw[i + 1].ca.unwrap());
    (b - a).cross(c - b)
}

type Ranges<'a> = HashMap<&'a str, Vec<(i32, i32, Ss)>>;

fn read_ss<'a>(cif: &Cif<'a>) -> Ranges<'a> {
    let mut out: Ranges = HashMap::new();
    let mut add = |cat: &str, ss_of: &dyn Fn(usize) -> Option<Ss>| {
        for r in 0..cif.rows(cat) {
            let (Ok(a), Ok(b)) = (cif.get(cat, r, "beg_label_seq_id").parse(), cif.get(cat, r, "end_label_seq_id").parse())
            else { continue };
            if let Some(s) = ss_of(r) {
                out.entry(cif.get(cat, r, "beg_label_asym_id")).or_default().push((a, b, s));
            }
        }
    };
    add("_struct_conf", &|r| {
        let t = cif.get("_struct_conf", r, "conf_type_id");
        if t.starts_with("HELX") { Some(Ss::Helix) } else if t.starts_with("STRN") { Some(Ss::Strand) } else { None }
    });
    add("_struct_sheet_range", &|_| Some(Ss::Strand));
    out
}

fn lookup(v: &[(i32, i32, Ss)], seq: i32) -> Ss {
    v.iter().find(|(a, b, _)| (*a..=*b).contains(&seq)).map_or(Ss::Coil, |x| x.2)
}

/// One- or two-residue pieces are too short to draw as anything but coil.
fn drop_short(ss: &mut [Ss]) {
    let mut i = 0;
    while i < ss.len() {
        let mut j = i;
        while j < ss.len() && ss[j] == ss[i] {
            j += 1;
        }
        let min = match ss[i] { Ss::Helix => 4, Ss::Strand => 3, _ => 0 };
        if j - i < min {
            ss[i..j].fill(Ss::Coil);
        }
        i = j;
    }
}

fn read_info(cif: &Cif, accession: &str) -> Info {
    // Name the entry after its largest-listed polymer (first in the file).
    let ent = (0..cif.rows("_entity")).find(|&r| cif.get("_entity", r, "type") == "polymer").unwrap_or(0);
    let organism = [
        ("_entity_src_gen", "pdbx_gene_src_scientific_name"),
        ("_entity_src_nat", "pdbx_organism_scientific"),
        ("_pdbx_entity_src_syn", "organism_scientific"),
        ("_ma_target_ref_db_details", "organism_scientific"),
    ]
    .iter()
    .map(|(c, f)| cif.get(c, 0, f))
    .find(|s| !s.is_empty())
    .unwrap_or("");
    Info {
        accession: accession.to_string(),
        name: tidy(cif.get("_entity", ent, "pdbx_description")),
        organism: sentence(organism),
        title: tidy(cif.get("_struct", 0, "title")),
    }
}

fn sentence(s: &str) -> String {
    if s.chars().any(|c| c.is_lowercase()) {
        return s.to_string();
    }
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase())
}

/// Old entries are in ALL CAPS; make those readable and flatten line breaks.
fn tidy(s: &str) -> String {
    sentence(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}
