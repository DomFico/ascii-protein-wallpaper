//! Small mmCIF reader. Only the handful of tables we need are kept.

use crate::math::{v3, M3, Xform, V3};
use std::collections::HashMap;

pub struct Atom<'a> {
    pub name: &'a str,
    pub element: &'a str,
    pub resn: &'a str,
    pub chain: &'a str,
    pub auth_chain: &'a str,
    pub seq: &'a str,
    pub auth_seq: &'a str,
    pub ins: &'a str,
    pub pos: V3,
    pub b: f32,
    pub het: bool,
}

#[derive(Default)]
pub struct Table<'a> {
    cols: Vec<&'a str>,
    vals: Vec<&'a str>,
}
impl<'a> Table<'a> {
    pub fn rows(&self) -> usize {
        if self.cols.is_empty() { 0 } else { self.vals.len() / self.cols.len() }
    }
    /// Value of a cell; mmCIF's "unknown" marks (`?` and `.`) come back as "".
    pub fn get(&self, row: usize, col: &str) -> &'a str {
        let Some(c) = self.cols.iter().position(|x| *x == col) else { return "" };
        match self.vals.get(row * self.cols.len() + c) {
            Some(&"?") | Some(&".") | None => "",
            Some(v) => v,
        }
    }
}

struct Tokens<'a> {
    s: &'a str,
    i: usize,
}
impl<'a> Iterator for Tokens<'a> {
    /// (text, was it quoted)
    type Item = (&'a str, bool);
    fn next(&mut self) -> Option<Self::Item> {
        let b = self.s.as_bytes();
        loop {
            while self.i < b.len() && b[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.i >= b.len() {
                return None;
            }
            let st = self.i;
            let line_start = st == 0 || b[st - 1] == b'\n';
            match b[st] {
                b'#' => {
                    while self.i < b.len() && b[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                b';' if line_start => {
                    let end = self.s[st + 1..].find("\n;").map(|e| st + 1 + e).unwrap_or(b.len());
                    self.i = (end + 2).min(b.len());
                    return Some((self.s[st + 1..end].trim(), true));
                }
                q @ (b'\'' | b'"') => {
                    self.i += 1;
                    while self.i < b.len()
                        && !(b[self.i] == q && b.get(self.i + 1).map_or(true, |c| c.is_ascii_whitespace()))
                    {
                        self.i += 1;
                    }
                    let t = &self.s[st + 1..self.i.min(b.len())];
                    self.i = (self.i + 1).min(b.len());
                    return Some((t, true));
                }
                _ => {
                    while self.i < b.len() && !b[self.i].is_ascii_whitespace() {
                        self.i += 1;
                    }
                    return Some((&self.s[st..self.i], false));
                }
            }
        }
    }
}

const KEEP: &[&str] = &[
    "_entry", "_struct", "_entity", "_entity_src_gen", "_entity_src_nat", "_pdbx_entity_src_syn",
    "_ma_target_ref_db_details", "_struct_conf", "_struct_sheet_range", "_pdbx_struct_assembly_gen",
    "_pdbx_struct_oper_list", "_ma_qa_metric", "_struct_asym",
];

pub struct Cif<'a> {
    pub tables: HashMap<&'a str, Table<'a>>,
}

impl<'a> Cif<'a> {
    pub fn get(&self, cat: &str, row: usize, col: &str) -> &'a str {
        self.tables.get(cat).map_or("", |t| t.get(row, col))
    }
    pub fn rows(&self, cat: &str) -> usize {
        self.tables.get(cat).map_or(0, |t| t.rows())
    }

    /// Parse a file, handing every atom of the first model to `on_atom`.
    pub fn parse(text: &'a str, mut on_atom: impl FnMut(Atom<'a>)) -> Cif<'a> {
        let mut tables: HashMap<&'a str, Table<'a>> = HashMap::new();
        let mut toks = Tokens { s: text, i: 0 }.peekable();
        while let Some((t, quoted)) = toks.next() {
            if quoted {
                continue;
            }
            if t.eq_ignore_ascii_case("loop_") {
                let mut cols = vec![];
                let mut cat = "";
                while let Some(&(n, false)) = toks.peek() {
                    let Some((c, f)) = n.split_once('.').filter(|_| n.starts_with('_')) else { break };
                    cat = c;
                    cols.push(f);
                    toks.next();
                }
                if cols.is_empty() {
                    continue;
                }
                let keep = KEEP.contains(&cat);
                let atoms = cat == "_atom_site";
                let idx: Vec<Option<usize>> = ATOM_COLS.iter().map(|n| cols.iter().position(|c| c == n)).collect();
                let mut vals: Vec<&str> = vec![];
                let mut first_model: Option<&str> = None;
                while let Some(&(v, q)) = toks.peek() {
                    if !q && (v.starts_with('_') || v.eq_ignore_ascii_case("loop_") || v.starts_with("data_")) {
                        break;
                    }
                    toks.next();
                    if !(keep || atoms) {
                        continue;
                    }
                    vals.push(v);
                    if atoms && vals.len() == cols.len() {
                        emit(&vals, &idx, &mut first_model, &mut on_atom);
                        vals.clear();
                    }
                }
                if keep {
                    tables.insert(cat, Table { cols, vals });
                }
            } else if t.starts_with('_') {
                let Some((cat, f)) = t.split_once('.') else { continue };
                let Some((v, _)) = toks.next() else { break };
                if KEEP.contains(&cat) {
                    let e = tables.entry(cat).or_default();
                    e.cols.push(f);
                    e.vals.push(v);
                }
            }
        }
        Cif { tables }
    }

    /// Chains and transforms of the first biological assembly.
    pub fn assembly(&self) -> Vec<(Xform, Vec<&'a str>)> {
        let mut ops: HashMap<&str, Xform> = HashMap::new();
        let ol = "_pdbx_struct_oper_list";
        for r in 0..self.rows(ol) {
            let m = |i: usize, j: usize| self.get(ol, r, &format!("matrix[{i}][{j}]")).parse().unwrap_or(0.0);
            let t = |i: usize| self.get(ol, r, &format!("vector[{i}]")).parse().unwrap_or(0.0);
            let row = |i| v3(m(i, 1), m(i, 2), m(i, 3));
            ops.insert(
                self.get(ol, r, "id"),
                Xform { r: M3([row(1), row(2), row(3)]), t: v3(t(1), t(2), t(3)) },
            );
        }
        let ag = "_pdbx_struct_assembly_gen";
        let mut out = vec![];
        for r in 0..self.rows(ag) {
            if self.get(ag, r, "assembly_id") != self.get(ag, 0, "assembly_id") {
                continue;
            }
            let chains: Vec<&str> = self.get(ag, r, "asym_id_list").split(',').map(str::trim).collect();
            for op in expand_ops(self.get(ag, r, "oper_expression")) {
                let mut x = Xform::ID;
                let mut ok = true;
                for id in &op {
                    match ops.get(id.as_str()) {
                        Some(o) => x = x.after(o),
                        None => ok = false,
                    }
                }
                if ok {
                    out.push((x, chains.clone()));
                }
            }
        }
        out
    }
}

const ATOM_COLS: &[&str] = &[
    "label_atom_id", "type_symbol", "label_comp_id", "label_asym_id", "label_seq_id", "auth_seq_id",
    "pdbx_PDB_ins_code", "Cartn_x", "Cartn_y", "Cartn_z", "B_iso_or_equiv", "group_PDB",
    "pdbx_PDB_model_num", "auth_asym_id",
];

fn emit<'a>(v: &[&'a str], idx: &[Option<usize>], first: &mut Option<&'a str>, f: &mut impl FnMut(Atom<'a>)) {
    let g = |i: usize| idx[i].map_or("", |c| v[c]);
    let model = g(12);
    if *first.get_or_insert(model) != model {
        return;
    }
    let (Ok(x), Ok(y), Ok(z)) = (g(7).parse(), g(8).parse(), g(9).parse()) else { return };
    f(Atom {
        name: g(0),
        element: g(1),
        resn: g(2),
        chain: g(3),
        auth_chain: if g(13).is_empty() { g(3) } else { g(13) },
        seq: g(4),
        auth_seq: g(5),
        ins: g(6),
        pos: v3(x, y, z),
        b: g(10).parse().unwrap_or(0.0),
        het: g(11) == "HETATM",
    });
}

/// "(1-3)(P,Q)" -> [[1,P],[1,Q],[2,P],...]
pub fn expand_ops(s: &str) -> Vec<Vec<String>> {
    let s = s.trim();
    let groups: Vec<&str> = if s.contains('(') {
        s.split(['(', ')']).filter(|g| !g.trim().is_empty()).collect()
    } else {
        vec![s]
    };
    let mut out: Vec<Vec<String>> = vec![vec![]];
    for g in groups {
        let mut ids = vec![];
        for part in g.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match part.split_once('-').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))) {
                Some((a, b)) if b >= a && b - a < 10_000 => ids.extend((a..=b).map(|i| i.to_string())),
                _ => ids.push(part.to_string()),
            }
        }
        out = out
            .iter()
            .flat_map(|p| {
                ids.iter().map(move |i| {
                    let mut q = p.clone();
                    q.push(i.clone());
                    q
                })
            })
            .take(5000)
            .collect();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn op_expressions() {
        assert_eq!(expand_ops("1"), vec![vec!["1"]]);
        assert_eq!(expand_ops("(1-3)").len(), 3);
        assert_eq!(expand_ops("(1-60)(P,Q)").len(), 120);
        assert_eq!(expand_ops("1,2,5").len(), 3);
    }
    #[test]
    fn tokens_handle_quotes_and_text_blocks() {
        let t = "data_x\n_struct.title\n;A 'b' c\n;\n_entry.id 'it''s x'\nloop_\n_entity.id\n_entity.d\n1 \"a b\"\n2 ?\n";
        let c = Cif::parse(t, |_| {});
        assert_eq!(c.get("_struct", 0, "title"), "A 'b' c");
        assert_eq!(c.rows("_entity"), 2);
        assert_eq!(c.get("_entity", 0, "d"), "a b");
        assert_eq!(c.get("_entity", 1, "d"), "");
    }
}
