//! Settings file: reading, checking, and changing single values in place.

use protein_engine::{color::ColorMode, mesh::Style, Axis, Rgb};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

pub const MODES: [&str; 8] =
    ["auto", "mono", "secondary", "sasa", "hydrophobicity", "chain", "sequence", "plddt"];
pub const AXES: [&str; 3] = ["vertical", "horizontal", "protein"];
const OLD_NAME: &str = "protein-wallpaper";
pub const TEMPLATE: &str = include_str!("../../data/config.toml");

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub pdb: String,
    pub daily: bool,
    pub view: View,
    pub motion: Motion,
    pub text: Text,
    pub color: Color,
    pub palette: HashMap<String, Vec<String>>,
    pub info: Info,
    pub desktop: Desktop,
}
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Tilt {
    Deg(f32),
    Word(String),
}
macro_rules! section {
    ($n:ident { $($f:ident : $t:ty = $d:expr),* $(,)? }) => {
        #[derive(Deserialize, Clone, Debug, PartialEq)]
        #[serde(default, deny_unknown_fields)]
        pub struct $n { $(pub $f: $t),* }
        impl Default for $n { fn default() -> Self { $n { $($f: $d),* } } }
    };
}
section!(View { size: f32 = 0.74, x: f32 = 0.5, y: f32 = 0.5, style: String = "auto".into(), ligands: bool = true,
    yaw: f32 = 0.0, pitch: Tilt = Tilt::Word("auto".into()), roll: f32 = 0.0 });
section!(Motion { mode: String = "spin".into(), axis: String = "vertical".into(), speed: f32 = 5.0, fps: f32 = 10.0 });
section!(Text { font: String = "auto".into(), size: f32 = 11.0, letter_spacing: f32 = 1.0, line_spacing: f32 = 0.9,
    characters: String = "clean".into() });
section!(Color { mode: String = "auto".into(), background: String = "#14161a".into(),
    foreground: String = "#d8d4c8".into(), depth_fade: f32 = 0.6 });
section!(Info { show: bool = true, corner: String = "bottom-right".into(), name: bool = true, accession: bool = true,
    organism: bool = true, description: bool = true });
section!(Desktop { monitor: String = "primary".into(), field: bool = true, field_corner: String = "bottom-left".into(), pause_when_covered: bool = true, match_menu_bar: bool = false });

impl Default for Config {
    fn default() -> Self {
        Config {
            pdb: "1EMA".into(), daily: true,
            view: Default::default(), motion: Default::default(), text: Default::default(), color: Default::default(),
            palette: HashMap::new(), info: Default::default(), desktop: Default::default(),
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("PROTEIN_WALLPAPER_CONFIG") {
            return p.into();
        }
        dir("XDG_CONFIG_HOME", ".config").join("config.toml")
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        let mut c: Config = toml::from_str(text).map_err(|e| {
            let line = e.span().map(|s| text[..s.start].matches('\n').count() + 1);
            let msg = e.message().to_string();
            line.map_or(msg.clone(), |l| format!("line {l}: {msg}"))
        })?;
        let pick = |what: &str, v: &str, ok: &[&str]| {
            if ok.contains(&v) { Ok(()) } else { Err(format!("{what} must be one of: {}", ok.join(", "))) }
        };
        pick("view.style", &c.view.style, &["auto", "cartoon", "trace", "surface", "spheres", "sticks"])?;
        pick("motion.mode", &c.motion.mode, &["spin", "sway", "still"])?;
        pick("motion.axis", &c.motion.axis, &AXES)?;
        pick("color.mode", &c.color.mode, &MODES)?;
        pick("info.corner", &c.info.corner, &["bottom-right", "bottom-left", "top-right", "top-left"])?;
        pick("desktop.field_corner", &c.desktop.field_corner, &["bottom-right", "bottom-left", "top-right", "top-left"])?;
        if let Tilt::Word(w) = &c.view.pitch {
            pick("view.pitch", w, &["auto"]).map_err(|_| "view.pitch must be a number or \"auto\"".to_string())?;
        }
        for (what, s) in [
            ("color.background", &c.color.background), ("color.foreground", &c.color.foreground),
        ] {
            Rgb::hex(s).ok_or(format!("{what} must look like \"#14161a\""))?;
        }
        for (k, list) in &c.palette {
            if ColorMode::parse(k).is_none() || list.is_empty() || list.iter().any(|s| Rgb::hex(s).is_none()) {
                return Err(format!("palette.{k} must be a list of colours like \"#14161a\""));
            }
        }
        c.view.size = c.view.size.clamp(0.1, 3.0);
        c.motion.fps = c.motion.fps.clamp(1.0, 60.0);
        c.text.size = c.text.size.clamp(5.0, 64.0);
        c.text.letter_spacing = c.text.letter_spacing.clamp(0.5, 3.0);
        c.text.line_spacing = c.text.line_spacing.clamp(0.5, 3.0);
        c.color.depth_fade = c.color.depth_fade.clamp(0.0, 1.0);
        Ok(c)
    }

    /// Read the settings file, creating it on first run.
    pub fn load() -> Result<Config, String> {
        let p = Self::path();
        if !p.exists() {
            write_atomic(&p, TEMPLATE.as_bytes()).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
        }
        let text = std::fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        let Some(new) = retire(&text) else { return Self::parse(&text) };
        let c = Self::parse(&new)?;
        let real = std::fs::canonicalize(&p).unwrap_or(p);
        write_atomic(&real, new.as_bytes()).map_err(|e| format!("cannot write {}: {e}", real.display()))?;
        Ok(c)
    }

    /// Change settings in the file, keeping the user's comments and layout.
    pub fn save(changes: &[(&str, &str)]) -> Result<Config, String> {
        Self::load()?;
        let p = Self::path();
        let new = edit(&std::fs::read_to_string(&p).map_err(|e| e.to_string())?, changes)?;
        let c = Self::parse(&new)?;
        // Writing through a link keeps dotfile setups intact.
        let real = std::fs::canonicalize(&p).unwrap_or(p);
        write_atomic(&real, new.as_bytes()).map_err(|e| format!("cannot write {}: {e}", real.display()))?;
        Ok(c)
    }

    pub fn axis(&self) -> Axis {
        match self.motion.axis.as_str() {
            "horizontal" => Axis::Horizontal,
            "protein" => Axis::Protein,
            _ => Axis::Vertical,
        }
    }
    pub fn background(&self) -> Rgb {
        Rgb::hex(&self.color.background).unwrap_or_default()
    }
    pub fn ink(&self) -> Rgb {
        Rgb::hex(&self.color.foreground).unwrap_or(Rgb(220, 220, 220))
    }

    pub fn engine_view(&self, cols: usize, rows: usize, cell: (f32, f32), area: (f32, f32)) -> protein_engine::View {
        let palette_for = |mode: ColorMode| -> Vec<Rgb> {
            match self.palette.get(mode.name()) {
                Some(l) => l.iter().filter_map(|s| Rgb::hex(s)).collect(),
                // Plain mode follows the text colour unless told otherwise.
                None if mode == ColorMode::Mono => vec![],
                None => mode.default_palette().iter().filter_map(|s| Rgb::hex(s)).collect(),
            }
        };
        let auto = self.color.mode == "auto";
        let mode = ColorMode::parse(&self.color.mode).unwrap_or(ColorMode::Secondary);
        protein_engine::View {
            cols, rows, cell, area,
            offset: (0.0, 0.0),
            size: self.view.size,
            center: (self.view.x, self.view.y),
            style: match self.view.style.as_str() {
                "cartoon" => Some(Style::Cartoon),
                "trace" => Some(Style::Trace),
                "spheres" => Some(Style::Spheres),
                "sticks" => Some(Style::Sticks),
                "surface" => Some(Style::Surface),
                _ => None,
            },
            ligands: self.view.ligands,
            yaw: self.view.yaw,
            pitch: match self.view.pitch { Tilt::Deg(d) => Some(d), _ => None },
            roll: self.view.roll,
            axis: self.axis(),
            mode,
            palette: palette_for(mode),
            surface_colors: auto.then(|| (ColorMode::Chain, palette_for(ColorMode::Chain))),
            ink: self.ink(),
            background: self.background(),
            depth_fade: self.color.depth_fade,
        }
    }
}

/// Drop settings that no longer exist. None if there are none.
fn retire(text: &str) -> Option<String> {
    let mut doc: toml_edit::DocumentMut = text.parse().ok()?;
    let mut found = false;
    if let Some(t) = doc.get_mut("color").and_then(|i| i.as_table_mut()) {
        for k in ["theme", "light_background", "light_foreground"] {
            found |= t.remove(k).is_some();
        }
    }
    found |= doc.remove("palette_light").is_some();
    found.then(|| doc.to_string())
}

pub fn edit(text: &str, changes: &[(&str, &str)]) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    for (key, raw) in changes {
        let mut val: toml_edit::Value = match raw.parse() {
            Ok(v) => v,
            Err(_) => toml_edit::Value::from(*raw),
        };
        let parts: Vec<&str> = key.split('.').collect();
        let item = match parts.as_slice() {
            [k] => doc.as_table_mut().entry(k),
            [s, k] => doc
                .as_table_mut()
                .entry(s)
                .or_insert(toml_edit::table())
                .as_table_mut()
                .ok_or(format!("{s} is not a section"))?
                .entry(k),
            _ => return Err(format!("unknown setting {key}")),
        };
        let item = item.or_insert(toml_edit::value(0));
        // Keep the comment that follows the old value. A bare word such as
        // 1e10 must stay text when the old value was text.
        if let Some(old) = item.as_value() {
            if old.is_str() && !val.is_str() && *key != "view.pitch" {
                val = toml_edit::Value::from(*raw);
            }
            *val.decor_mut() = old.decor().clone();
        }
        *item = toml_edit::Item::Value(val);
    }
    Ok(doc.to_string())
}

fn dir(var: &str, fallback: &str) -> PathBuf {
    let base = std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            let env = |k| PathBuf::from(std::env::var_os(k).unwrap_or_default());
            if cfg!(windows) {
                return env(if var == "XDG_CACHE_HOME" { "LOCALAPPDATA" } else { "APPDATA" });
            }
            env("HOME").join(fallback)
        });
    let (new, old) = (base.join("ascii-protein-wallpaper"), base.join(OLD_NAME));
    if !new.exists() && old.exists() { old } else { new }
}
/// Folders from before the program was renamed stay in use until this runs.
pub fn move_old_folders() {
    for (var, fallback) in [("XDG_CONFIG_HOME", ".config"), ("XDG_CACHE_HOME", ".cache")] {
        let d = dir(var, fallback);
        if d.ends_with(OLD_NAME) {
            let _ = std::fs::rename(&d, d.with_file_name("ascii-protein-wallpaper"));
        }
    }
}
pub fn cache_dir() -> PathBuf {
    dir("XDG_CACHE_HOME", ".cache")
}

/// Write to a side file first so a crash never leaves half a file.
pub fn write_atomic(p: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, p)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn template_matches_defaults() {
        assert_eq!(Config::parse(TEMPLATE).unwrap(), Config::default());
    }
    #[test]
    fn edit_keeps_comments_and_text_codes() {
        let t = edit(TEMPLATE, &[("pdb", "1E10"), ("view.size", "0.5"), ("view.pitch", "30")]).unwrap();
        let c = Config::parse(&t).unwrap();
        assert_eq!(c.pdb, "1E10");
        assert_eq!(c.view.size, 0.5);
        assert_eq!(c.view.pitch, Tilt::Deg(30.0));
        assert!(t.contains("# share of the screen height"));
    }
    #[test]
    fn retired_settings_are_dropped() {
        assert_eq!(retire(TEMPLATE), None);
        let old = edit(TEMPLATE, &[("color.theme", "light")]).unwrap();
        assert!(Config::parse(&old).is_err());
        assert_eq!(Config::parse(&retire(&old).unwrap()).unwrap(), Config::default());
    }
    #[test]
    fn bad_values_are_explained() {
        assert!(Config::parse("[motion]\nmode=\"fast\"").unwrap_err().contains("motion.mode"));
        assert!(Config::parse("nope = 1").is_err());
    }
}
