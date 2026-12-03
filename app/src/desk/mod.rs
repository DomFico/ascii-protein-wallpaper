//! What the program needs from the desktop. Each system has its own version of
//! `Desk` with the same functions; everything else is shared.
//!
//! All positions are in real pixels, with 0,0 at the top left of `screen`.

use crate::font::Canvas;

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "mac.rs")]
#[cfg_attr(windows, path = "win.rs")]
mod imp;
pub use imp::{stop, Desk};

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

pub const RUNNING: &str = "The protein wallpaper is already running.";
pub const NOT_RUNNING: &str = "The protein wallpaper is not running.";

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Rect {
    pub fn intersect(self, o: Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        Rect { x, y, w: (self.x + self.w).min(o.x + o.w) - x, h: (self.y + self.h).min(o.y + o.h) - y }
    }
    pub fn has(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    /// The part that lies on this picture.
    pub fn on(self, cv: &Canvas) -> Rect {
        self.intersect(Rect { x: 0, y: 0, w: cv.w as i32, h: cv.h as i32 })
    }
}

/// `Wall` is the protein, under the icons. `Panel` is the code and menu, over
/// them. `Over` is the arrange layer, over everything on the desktop.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Win {
    Wall,
    Panel,
    Over,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pointer {
    Arrow,
    Text,
    Hand,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Enter,
    Esc,
    Back,
    Paste,
    Char(char),
}

/// Positions are inside the window named.
#[derive(Clone, PartialEq, Debug)]
#[allow(dead_code)] // no system needs all of them
pub enum Ev {
    Expose(Win, Rect),
    Move(Win, i32, i32),
    Leave,
    /// Button 1 left, 3 right, 4 wheel up, 5 wheel down.
    Press { win: Win, x: i32, y: i32, button: u8, shift: bool },
    Release(Win),
    Key(Win, Key),
    /// The panel lost the keyboard.
    Blur,
    Pasted(String),
    /// The screen changed size.
    Screen,
    /// A bar or dock moved.
    Area,
}
