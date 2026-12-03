//! Two separate steps: a *property* gives each residue a value, and a
//! *palette* (a plain list of colours) turns values into colours.

use crate::model::{Model, Residue, Ss};
use crate::props;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn hex(s: &str) -> Option<Rgb> {
        let s = s.trim().trim_start_matches('#');
        if s.len() != 6 || !s.is_ascii() {
            return None;
        }
        let p = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).ok();
        Some(Rgb(p(0)?, p(2)?, p(4)?))
    }
    pub fn mix(self, o: Rgb, t: f32) -> Rgb {
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Rgb(m(self.0, o.0), m(self.1, o.1), m(self.2, o.2))
    }
    fn lab(self) -> [f32; 3] {
        let f = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        let (r, g, b) = (f(self.0), f(self.1), f(self.2));
        let l = (0.412_221_47 * r + 0.536_332_54 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b).cbrt();
        [
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        ]
    }
    fn from_lab([a, b, c]: [f32; 3]) -> Rgb {
        let l = (a + 0.396_337_78 * b + 0.215_803_76 * c).powi(3);
        let m = (a - 0.105_561_346 * b - 0.063_854_17 * c).powi(3);
        let s = (a - 0.089_484_18 * b - 1.291_485_5 * c).powi(3);
        let g = |v: f32| {
            let v = v.clamp(0.0, 1.0);
            let v = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
            (v * 255.0).round() as u8
        };
        Rgb(
            g(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s),
            g(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s),
            g(-0.004_196_086 * l - 0.703_418_6 * m + 1.707_614_7 * s),
        )
    }
    /// Blend that looks even to the eye (Oklab).
    pub fn mix_even(self, o: Rgb, t: f32) -> Rgb {
        let (a, b) = (self.lab(), o.lab());
        Rgb::from_lab([0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorMode {
    Mono,
    Secondary,
    Sasa,
    Hydrophobicity,
    Chain,
    Sequence,
    Plddt,
}

/// What a property says about one residue.
#[derive(Clone, Copy, Debug)]
pub enum Value {
    /// 0..1 along a gradient.
    Scalar(f32),
    /// Pick the n-th colour.
    Class(usize),
    /// This property does not apply here.
    None,
}

impl ColorMode {
    pub const ALL: [ColorMode; 7] = [
        ColorMode::Mono, ColorMode::Secondary, ColorMode::Sasa, ColorMode::Hydrophobicity, ColorMode::Chain,
        ColorMode::Sequence, ColorMode::Plddt,
    ];
    pub fn name(self) -> &'static str {
        ["mono", "secondary", "sasa", "hydrophobicity", "chain", "sequence", "plddt"][self as usize]
    }
    pub fn parse(s: &str) -> Option<ColorMode> {
        Self::ALL.into_iter().find(|m| m.name() == s)
    }
    pub fn applies(self, m: &Model) -> bool {
        self != ColorMode::Plddt || m.has_plddt
    }

    pub fn value(self, m: &Model, instance: usize, r: &Residue) -> Value {
        match self {
            ColorMode::Mono => Value::None,
            ColorMode::Secondary => Value::Class(match r.ss {
                Ss::Helix => 0,
                Ss::Strand => 1,
                Ss::Coil => 2,
                Ss::Nucleic => 3,
            }),
            ColorMode::Sasa => Value::Scalar((r.rsa / 0.8).min(1.0)),
            ColorMode::Hydrophobicity => props::hydrophobicity(r.aa).map_or(Value::None, Value::Scalar),
            ColorMode::Chain => Value::Class(instance),
            ColorMode::Sequence => Value::Scalar(r.along),
            // The four confidence bands AlphaFold DB uses.
            ColorMode::Plddt if m.has_plddt => Value::Class(match r.b {
                b if b > 90.0 => 0,
                b if b > 70.0 => 1,
                b if b > 50.0 => 2,
                _ => 3,
            }),
            ColorMode::Plddt => Value::None,
        }
    }

    pub fn default_palette(self) -> &'static [&'static str] {
        match self {
            ColorMode::Mono => &["#d8d4c8"],
            // helix, strand, coil, DNA/RNA
            ColorMode::Secondary => &["#e08a76", "#6fb3b8", "#8f8da0", "#c9ad6a"],
            // buried -> exposed
            ColorMode::Sasa => &["#6272a8", "#8f9dbd", "#d9cfae", "#e6a15c"],
            // likes water -> avoids water
            ColorMode::Hydrophobicity => &["#5b9bb5", "#b9b7b2", "#d98f5c"],
            ColorMode::Chain => &[
                "#7fa8c9", "#d99a7c", "#8fb996", "#c490b0", "#cdb676", "#8c93c9", "#7dbab5", "#c98080", "#a8b87a",
                "#b09ac9",
            ],
            // start -> end
            ColorMode::Sequence => &["#5f7fbf", "#63b0a8", "#b9bf7a", "#dd9a66", "#c9607a"],
            // very high, confident, low, very low
            ColorMode::Plddt => &["#4f7fd9", "#74bfd9", "#d9c46a", "#d98a55"],
        }
    }
}

pub fn apply_palette(v: Value, palette: &[Rgb], fallback: Rgb) -> Rgb {
    match v {
        _ if palette.is_empty() => fallback,
        Value::None => fallback,
        Value::Class(i) => palette[i % palette.len()],
        Value::Scalar(t) => {
            let x = t.clamp(0.0, 1.0) * (palette.len() - 1) as f32;
            let i = (x as usize).min(palette.len().saturating_sub(2));
            palette[i].mix_even(*palette.get(i + 1).unwrap_or(&palette[i]), x - i as f32)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hex_and_gradient() {
        assert_eq!(Rgb::hex("#102030"), Some(Rgb(16, 32, 48)));
        assert_eq!(Rgb::hex("nope"), None);
        let p = [Rgb(0, 0, 0), Rgb(255, 255, 255)];
        assert_eq!(apply_palette(Value::Scalar(0.0), &p, Rgb(1, 1, 1)), Rgb(0, 0, 0));
        assert_eq!(apply_palette(Value::Scalar(1.0), &p, Rgb(1, 1, 1)), Rgb(255, 255, 255));
        assert_eq!(apply_palette(Value::Scalar(0.5), &p[..1], Rgb(1, 1, 1)), Rgb(0, 0, 0));
    }
}
