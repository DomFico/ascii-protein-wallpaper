//! Gets structures: from the cache if possible, otherwise from the internet.

use crate::config::{cache_dir, write_atomic};
use protein_engine::{model::CACHE_VERSION, Model};
use std::io::Read;
use std::time::Duration;

const MAX_DOWNLOAD: u64 = 120 << 20;
const MAX_TEXT: u64 = 1400 << 20;
/// Ships with the program so a first run without internet still works.
const BUILT_IN: (&str, &[u8]) = ("1EMA", include_bytes!("../../data/1EMA.cif.gz"));

#[derive(Debug)]
pub enum Error {
    BadCode,
    NotFound,
    Offline,
    TooBig,
    Other(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::BadCode => write!(f, "not a PDB code"),
            Error::NotFound => write!(f, "not found"),
            Error::Offline => write!(f, "no connection"),
            Error::TooBig => write!(f, "too large to show"),
            Error::Other(s) => write!(f, "{s}"),
        }
    }
}

/// Clean up what the user typed: "1ema" -> "1EMA", "af-p69905-f1" -> "AF-P69905-F1".
pub fn normalize(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_uppercase();
    let alnum = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphanumeric());
    if s.len() == 4 && alnum(&s) && s.as_bytes()[0].is_ascii_digit() {
        return Some(s);
    }
    if let Some(r) = s.strip_prefix("PDB_") {
        if r.len() == 8 && alnum(r) {
            // Long form of an old code: pdb_00001ema is the same as 1EMA.
            return Some(r.strip_prefix("0000").map_or_else(|| format!("pdb_{}", r.to_lowercase()), str::to_string));
        }
    }
    if let Some(r) = s.strip_prefix("AF-") {
        let mut it = r.split('-');
        let (acc, part) = (it.next()?, it.next().unwrap_or("F1"));
        if (acc.len() == 6 || acc.len() == 10) && alnum(acc) && part.starts_with('F') && alnum(part) && it.next().is_none() {
            return Some(format!("AF-{acc}-{part}"));
        }
    }
    None
}

pub fn load(code: &str) -> Result<Model, Error> {
    let code = normalize(code).ok_or(Error::BadCode)?;
    let dir = cache_dir();
    let ready = dir.join(format!("ready/{code}.v{CACHE_VERSION}.bin"));
    if let Some(m) = std::fs::read(&ready).ok().and_then(|b| postcard::from_bytes::<Model>(&b).ok()) {
        return Ok(m);
    }
    let file = dir.join(format!("files/{code}.cif.gz"));
    if let Ok(gz) = std::fs::read(&file) {
        match build(&gz, &code) {
            Ok(m) => {
                keep(&ready, &m);
                return Ok(m);
            }
            // A damaged cached copy: forget it and download again.
            Err(_) => { let _ = std::fs::remove_file(&file); }
        }
    }
    let got = download(&code);
    let gz = match got {
        Ok(gz) => gz,
        Err(Error::Offline) if code == BUILT_IN.0 => BUILT_IN.1.to_vec(),
        Err(e) => return Err(e),
    };
    let m = build(&gz, &code)?;
    let _ = write_atomic(&file, &gz);
    keep(&ready, &m);
    Ok(m)
}

/// The copy that ships with the program.
pub fn built_in() -> Model {
    build(BUILT_IN.1, BUILT_IN.0).expect("built-in structure is valid")
}

fn keep(path: &std::path::Path, m: &Model) {
    if let Ok(b) = postcard::to_allocvec(m) {
        let _ = write_atomic(path, &b);
    }
}

fn build(gz: &[u8], code: &str) -> Result<Model, Error> {
    let mut raw = vec![];
    if gz.starts_with(&[0x1f, 0x8b]) {
        flate2::read::MultiGzDecoder::new(gz)
            .take(MAX_TEXT + 1)
            .read_to_end(&mut raw)
            .map_err(|_| Error::Other("damaged download".into()))?;
    } else {
        raw.extend_from_slice(gz);
    }
    if raw.len() as u64 > MAX_TEXT {
        return Err(Error::TooBig);
    }
    let text = String::from_utf8(raw).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Model::from_cif(&text, code).map_err(Error::Other)
}

fn download(code: &str) -> Result<Vec<u8>, Error> {
    if let Some(rest) = code.strip_prefix("AF-") {
        let acc = rest.split('-').next().unwrap_or(rest);
        // The file name changes with each AlphaFold DB release, so ask for it.
        let list = get(&format!("https://alphafold.ebi.ac.uk/api/prediction/{acc}"), 4 << 20)?;
        let text = String::from_utf8_lossy(&list);
        let want = format!("/AF-{rest}-");
        let url = text
            .split('"')
            .find(|s| s.starts_with("https://alphafold.ebi.ac.uk/") && s.contains(&want) && s.ends_with(".cif"))
            .ok_or(Error::NotFound)?;
        return get(url, MAX_DOWNLOAD);
    }
    get(&format!("https://files.rcsb.org/download/{code}.cif.gz"), MAX_DOWNLOAD)
}

fn get(url: &str, limit: u64) -> Result<Vec<u8>, Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(180)))
        .user_agent("ascii-protein-wallpaper")
        .build()
        .into();
    let mut r = agent.get(url).call().map_err(|e| match e {
        ureq::Error::StatusCode(400 | 404 | 422) => Error::NotFound,
        ureq::Error::StatusCode(c) => Error::Other(format!("server error {c}")),
        _ => Error::Offline,
    })?;
    r.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| match e {
        ureq::Error::BodyExceedsLimit(_) => Error::TooBig,
        _ => Error::Offline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codes() {
        assert_eq!(normalize(" 1ema "), Some("1EMA".into()));
        assert_eq!(normalize("pdb_00001ema"), Some("1EMA".into()));
        assert_eq!(normalize("af-p69905"), Some("AF-P69905-F1".into()));
        for bad in ["", "ema1", "1em", "../x", "AF-", "AF-P69905-F1-2", "1em/"] {
            assert_eq!(normalize(bad), None, "{bad}");
        }
    }
    #[test]
    fn built_in_structure_loads() {
        let m = built_in();
        assert!(m.residue_count() > 200);
        let strands = m.chains[0].residues.iter().filter(|r| r.ss == protein_engine::model::Ss::Strand).count();
        assert!(strands > 80, "GFP is a barrel of strands, got {strands}");
        assert!(m.chains[0].residues.iter().any(|r| r.rsa > 0.5));
        assert!(m.chains[0].residues.iter().any(|r| r.rsa < 0.02));
    }
}
