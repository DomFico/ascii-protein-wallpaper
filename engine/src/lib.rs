//! Protein structure in, grid of coloured ASCII characters out.
//!
//! Pipeline: `cif` (file text) -> `model` (residues + properties) -> `mesh`
//! (3D shapes) -> `render` (shaded picture) -> `ascii` (characters).
//! This crate does no input/output and has no desktop code in it.

pub mod ascii;
pub mod cif;
pub mod color;
pub mod math;
pub mod mesh;
pub mod model;
pub mod props;
pub mod render;

pub use ascii::{Cell, Frame, GlyphSet};
pub use color::{ColorMode, Rgb};
pub use model::Model;
pub use render::{Axis, Renderer, View};
