//! Linux desktop part. Two windows: the wallpaper itself (under the desktop
//! icons, ignores the mouse) and a small panel with the code box (above them).

use crate::config::{Config, Tilt, AXES, MODES};
use crate::font::{Canvas, Face};
use crate::{daily, fetch};
#[path = "arrange.rs"]
mod arrange;

use arrange::Arrange;
use protein_engine::{ascii::BLANK, Axis, Cell, GlyphSet, Model, Renderer, Rgb, View};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::dpms::ConnectionExt as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_DESKTOP, _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_STATE, _NET_WM_STATE_STICKY, _NET_WM_STATE_SKIP_TASKBAR, _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_STATE_BELOW, _NET_WM_STATE_HIDDEN, _NET_WM_WINDOW_OPACITY, _NET_WM_DESKTOP, _NET_CURRENT_DESKTOP, _NET_WORKAREA,
        _NET_CLIENT_LIST_STACKING, _NET_ACTIVE_WINDOW, _NET_RESTACK_WINDOW, _NET_SHOWING_DESKTOP, _NET_WM_NAME, _NET_WM_PID,
        _GTK_FRAME_EXTENTS, UTF8_STRING, CLIPBOARD, WM_PROTOCOLS, WM_DELETE_WINDOW, WM_TAKE_FOCUS, PROTEIN_PASTE,
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}
impl Rect {
    fn intersect(self, o: Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        Rect { x, y, w: (self.x + self.w).min(o.x + o.w) - x, h: (self.y + self.h).min(o.y + o.h) - y }
    }
    fn has(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

/// Text that lies over a picture. Only its strokes cover anything.
#[derive(Default)]
struct Overlay {
    r: Rect,
    /// Blue, green, red, strength.
    px: Vec<[u8; 4]>,
}
impl Overlay {
    fn new(r: Rect) -> Overlay {
        Overlay { r, px: vec![[0; 4]; (r.w.max(0) * r.h.max(0)) as usize] }
    }
    /// `x` and `y` are screen pixels.
    fn text(&mut self, face: &mut Face, x: i32, y: i32, s: &str, ink: Rgb) {
        let (w, h) = (face.w, face.h);
        for (i, c) in s.chars().enumerate() {
            let left = x + (i * w) as i32;
            let g = face.glyph(c);
            for gy in 0..h {
                for gx in 0..w {
                    let (px, py) = (left + gx as i32, y + gy as i32);
                    if self.r.has(px, py) {
                        let at = (py - self.r.y) * self.r.w + px - self.r.x;
                        self.px[at as usize] = [ink.2, ink.1, ink.0, g[gy * w + gx]];
                    }
                }
            }
        }
    }
    /// Lay the text over the part of the picture inside `clip`.
    fn blend(&self, cv: &mut Canvas, clip: Rect) {
        let c = self.r.intersect(clip).intersect(Rect { x: 0, y: 0, w: cv.w as i32, h: cv.h as i32 });
        for y in c.y..c.y + c.h {
            for x in c.x..c.x + c.w {
                let [b, g, r, a] = self.px[((y - self.r.y) * self.r.w + x - self.r.x) as usize];
                if a == 0 {
                    continue;
                }
                let i = (y as usize * cv.w + x as usize) * 4;
                for (d, s) in cv.px[i..i + 4].iter_mut().zip([b, g, r, 255]) {
                    *d = ((s as u32 * a as u32 + *d as u32 * (255 - a as u32) + 127) / 255) as u8;
                }
            }
        }
    }
}

/// What a click on a word in the panel does.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Color,
    Motion,
    Daily,
    Random,
    Info,
    More,
    Back,
    Axis,
    Style,
    Speed,
    Detail,
    Zoom,
    Arrange,
    Reset,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Main,
    More,
}

/// Character height for each detail level, 1 (chunky) to 10 (fine).
fn detail_size(level: f32) -> f32 {
    17.0 - level
}

const PANEL_CHARS: usize = 97;
const FIELD_CHARS: usize = 34;

/// How long the menu waits after the pointer leaves, then how long it fades.
const MENU_HOLD: Duration = Duration::from_millis(2200);
/// A load has to take this long before the code line mentions it.
const LOADING_NOTE: Duration = Duration::from_millis(400);
const MENU_IN: f32 = 0.20;
const MENU_OUT: f32 = 1.4;
/// Brightness of text at rest, with the menu open, and under the pointer.
const REST: f32 = 0.48;
const OPEN: f32 = 0.60;
const BRIGHT: f32 = 1.0;

/// Soft start and soft stop.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Move towards a target smoothly: quick to light up, slower to dim.
fn glide(now: &mut f32, target: f32, dt: f32) {
    let time = if target > *now { 0.07 } else { 0.22 };
    *now += (target - *now) * (1.0 - (-dt / time).exp());
    if (target - *now).abs() < 0.004 {
        *now = target;
    }
}

struct App {
    c: RustConnection,
    a: Atoms,
    root: Window,
    depth: u8,
    wall: Window,
    panel: Window,
    gc: Gcontext,
    cfg: Config,
    cfg_seen: Option<SystemTime>,
    /// Set if the settings file has a mistake; shown until it is fixed.
    cfg_error: Option<String>,
    dpi: f32,

    screen: Rect,
    area: Rect,
    face: Face,
    glyphs: GlyphSet,
    small: Face,
    canvas: Canvas,
    shown: Vec<Cell>,
    info: Overlay,
    view: View,
    renderer: Renderer,

    model: Option<Model>,
    next: Option<Model>,
    fade: f32,
    angle: f32,
    clock: f32,
    /// Axis in use. It only follows the setting once the old spin is undone.
    axis: Axis,

    tx: mpsc::Sender<(u64, String, Result<Model, fetch::Error>)>,
    rx: mpsc::Receiver<(u64, String, Result<Model, fetch::Error>)>,
    job: u64,
    loading: Option<String>,
    loading_since: Instant,
    wanted: String,
    retry: Option<(Instant, u32)>,

    hover: bool,
    editing: bool,
    typed: String,
    message: Option<(String, Instant)>,
    panel_dirty: bool,
    actions: Vec<(Rect, Action)>,
    /// See-through panel (needs a compositor, as GNOME has).
    panel_depth: u8,
    panel_gc: Gcontext,
    panel_shape: Option<(i16, i16, u16, u16)>,
    pointer: (i32, i32),
    /// Menu visibility, 0 to 1, and when it may start to fade.
    menu: f32,
    menu_until: Instant,
    /// Highlight of each menu word and of the code, 0 to 1.
    glow: [f32; 10],
    /// Where each menu word is now; they slide when a neighbour changes length.
    word_x: Vec<f32>,
    /// Last word clicked, so clicking again without moving hits it again.
    held: Option<(i32, i32, Rect, Action)>,
    page: Page,
    /// "reset" asks once more until this time.
    sure: Option<Instant>,
    /// Changes on screen that still have to be written to the settings file.
    unsaved: Vec<(String, String)>,
    save_at: Instant,
    repaint: bool,
    painted: Instant,
    panel_visual: Visualid,
    panel_cmap: Colormap,
    arrange: Option<Arrange>,
    code_light: f32,
    panel_clock: Instant,
    cursors: [Cursor; 3],
    cursor_now: usize,
    keys: Vec<u32>,
    keys_per: usize,
    min_key: u8,

    paused: bool,
    last_stack: Instant,
    wm_types: HashMap<Window, bool>,
}

/// Stop the copy that is running now, if any.
pub fn stop() -> Result<(), String> {
    let go = || -> Res<bool> {
        let (c, _) = x11rb::connect(None)?;
        let lock = c.intern_atom(false, b"_PROTEIN_WALLPAPER")?.reply()?.atom;
        let owner = c.get_selection_owner(lock)?.reply()?.owner;
        if owner == x11rb::NONE {
            return Ok(false);
        }
        // Closing its connection ends the program, whatever it is called.
        c.kill_client(owner)?.check()?;
        Ok(true)
    };
    match go().map_err(|e| e.to_string())? {
        true => Ok(()),
        false => Err("The protein wallpaper is not running.".into()),
    }
}

pub fn run() -> Result<(), String> {
    start().map_err(|e| e.to_string())
}

fn start() -> Res<()> {
    let (c, num) = x11rb::connect(None).map_err(|e| format!("No X11 display to draw on: {e}"))?;
    let screen = c.setup().roots[num].clone();
    let a = Atoms::new(&c)?.reply()?;
    // One copy at a time.
    let lock = c.intern_atom(false, b"_PROTEIN_WALLPAPER")?.reply()?.atom;
    if c.get_selection_owner(lock)?.reply()?.owner != x11rb::NONE {
        return Err("The protein wallpaper is already running.".into());
    }
    crate::config::move_old_folders();
    let (cfg, cfg_error) = match Config::load() {
        Ok(c) => (c, None),
        Err(e) => (Config::default(), Some(e)),
    };
    let dpi = ui_scale(&c, screen.root);
    let face = Face::for_protein(&cfg.text, dpi)?;
    let small = Face::new(&cfg.text.font, 12.0 * dpi, 1.0, 1.15)?;
    let (tx, rx) = mpsc::channel();
    let gc = c.generate_id()?;
    c.create_gc(gc, screen.root, &CreateGCAux::new().graphics_exposures(0))?;
    let (wall, panel) = (c.generate_id()?, c.generate_id()?);
    c.change_window_attributes(
        screen.root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
    )?;
    let view = cfg.engine_view(1, 1, (1.0, 1.0), (1.0, 1.0));
    let mut app = App {
        root: screen.root, depth: screen.root_depth, a, wall, panel, gc,
        cfg_seen: mtime(), cfg_error, dpi,
        screen: Rect::default(), area: Rect::default(),
        glyphs: GlyphSet::new(b" ", b"", |_| [0.0; 6]),
        face, small,
        canvas: Canvas::new(1, 1, cfg.background()),
        shown: vec![], info: Overlay::default(), view, renderer: Renderer::default(),
        model: None, next: None, fade: 0.0, angle: 0.0, clock: 0.0, axis: cfg.axis(),
        tx, rx, job: 0, loading: None, loading_since: Instant::now(), wanted: String::new(), retry: None,
        hover: false, editing: false, typed: String::new(), message: None, panel_dirty: true, actions: vec![],
        panel_depth: 0, panel_gc: gc, panel_shape: None, pointer: (-1, -1), menu: 0.0, menu_until: Instant::now(),
        glow: [0.0; 10], word_x: vec![], held: None, page: Page::Main, sure: None,
        unsaved: vec![], save_at: Instant::now(), repaint: false, painted: Instant::now(),
        panel_visual: 0, panel_cmap: 0, arrange: None, code_light: REST, panel_clock: Instant::now(), cursors: [0; 3], cursor_now: 0,
        keys: vec![], keys_per: 1, min_key: 8,
        paused: false, last_stack: Instant::now(), wm_types: HashMap::new(),
        cfg, c,
    };
    app.load_keys()?;
    app.measure()?;
    app.make_windows()?;
    app.c.set_selection_owner(wall, lock, x11rb::CURRENT_TIME)?;
    app.rebuild()?;
    app.choose();
    app.run_loop()
}

fn mtime() -> Option<SystemTime> {
    std::fs::metadata(Config::path()).and_then(|m| m.modified()).ok()
}

/// Text size multiplier from the desktop's DPI setting.
fn ui_scale(c: &RustConnection, root: Window) -> f32 {
    let text = c
        .get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 65536)
        .ok()
        .and_then(|r| r.reply().ok())
        .map(|r| String::from_utf8_lossy(&r.value).into_owned())
        .unwrap_or_default();
    let dpi: Option<f32> = text.lines().find_map(|l| l.strip_prefix("Xft.dpi:")?.trim().parse().ok());
    (dpi.unwrap_or(96.0) / 96.0).clamp(0.75, 4.0)
}

impl App {
    fn load_keys(&mut self) -> Res<()> {
        let s = self.c.setup();
        self.min_key = s.min_keycode;
        let r = self.c.get_keyboard_mapping(s.min_keycode, s.max_keycode - s.min_keycode + 1)?.reply()?;
        self.keys_per = r.keysyms_per_keycode as usize;
        self.keys = r.keysyms;
        Ok(())
    }

    fn prop32(&self, w: Window, p: Atom) -> Vec<u32> {
        self.c
            .get_property(false, w, p, AtomEnum::ANY, 0, 4096)
            .ok()
            .and_then(|r| r.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    /// Find the screen size and the usable part of the chosen monitor.
    fn measure(&mut self) -> Res<()> {
        let g = self.c.get_geometry(self.root)?.reply()?;
        self.screen = Rect { x: 0, y: 0, w: g.width as i32, h: g.height as i32 };
        let mut mon = self.screen;
        if let Ok(list) = self.c.randr_get_monitors(self.root, true).map_err(drop).and_then(|r| r.reply().map_err(drop)) {
            let want = &self.cfg.desktop.monitor;
            let named = list.monitors.iter().find(|m| {
                self.c.get_atom_name(m.name).ok().and_then(|r| r.reply().ok()).is_some_and(|n| n.name == want.as_bytes())
            });
            if let Some(m) = named.or(list.monitors.iter().find(|m| m.primary)).or(list.monitors.first()) {
                mon = Rect { x: m.x as i32, y: m.y as i32, w: m.width as i32, h: m.height as i32 };
            }
        }
        // Stay clear of the top bar and the dock.
        let wa = self.prop32(self.root, self.a._NET_WORKAREA);
        self.area = mon;
        let desk = self.prop32(self.root, self.a._NET_CURRENT_DESKTOP).first().copied().unwrap_or(0) as usize * 4;
        if let Some(v) = wa.get(desk..desk + 4).or(wa.get(..4)) {
            let r = mon.intersect(Rect { x: v[0] as i32, y: v[1] as i32, w: v[2] as i32, h: v[3] as i32 });
            if r.w > mon.w / 2 && r.h > mon.h / 2 {
                self.area = r;
            }
        }
        Ok(())
    }

    fn panel_rect(&self) -> Rect {
        let pad = (20.0 * self.dpi) as i32;
        let (w, h) = ((PANEL_CHARS * self.small.w) as i32, self.small.h as i32 * 2 + 8);
        let a = self.area;
        Rect {
            x: if self.at_right() { a.x + a.w - pad - w } else { a.x + pad },
            y: if self.at_top() { a.y + pad } else { a.y + a.h - pad - h },
            w, h,
        }
    }

    fn at_right(&self) -> bool {
        self.cfg.desktop.field_corner.ends_with("right")
    }
    fn at_top(&self) -> bool {
        self.cfg.desktop.field_corner.starts_with("top")
    }
    /// The code line sits nearest the screen edge, the menu on the other side of it.
    fn code_y(&self) -> i32 {
        if self.at_top() { 0 } else { self.panel_rect().h / 2 }
    }
    fn menu_y(&self) -> i32 {
        if self.at_top() { self.panel_rect().h / 2 } else { 0 }
    }
    fn on_code_line(&self, y: i32) -> bool {
        (y >= self.panel_rect().h / 2) != self.at_top()
    }

    fn make_windows(&mut self) -> Res<()> {
        let bg = self.cfg.background();
        let pixel = (bg.0 as u32) << 16 | (bg.1 as u32) << 8 | bg.2 as u32;
        let visual = self.c.setup().roots.iter().find(|s| s.root == self.root).map_or(0, |s| s.root_visual);
        let p = self.panel_rect();
        // Arrow, text caret, hand.
        self.cursors = [self.cursor(68)?, self.cursor(152)?, self.cursor(60)?];
        // Use a see-through window if the desktop can show one.
        let screen = self.c.setup().roots.iter().find(|s| s.root == self.root).cloned().ok_or("no screen")?;
        let num = self.c.setup().roots.iter().position(|s| s.root == self.root).unwrap_or(0);
        let cm = self.c.intern_atom(false, format!("_NET_WM_CM_S{num}").as_bytes())?.reply()?.atom;
        let composited = self.c.get_selection_owner(cm)?.reply()?.owner != x11rb::NONE;
        let argb = screen.allowed_depths.iter().filter(|d| d.depth == 32).flat_map(|d| &d.visuals).find(|v| {
            v.class == VisualClass::TRUE_COLOR && v.red_mask == 0xff0000 && v.green_mask == 0xff00 && v.blue_mask == 0xff
        }).map(|v| v.visual_id).filter(|_| composited);
        self.panel_depth = if argb.is_some() { 32 } else { self.depth };
        self.panel_visual = argb.unwrap_or(visual);
        self.panel_cmap = self.c.generate_id()?;
        self.c.create_colormap(ColormapAlloc::NONE, self.panel_cmap, self.root, self.panel_visual)?;
        let keys = EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::KEY_PRESS | EventMask::ENTER_WINDOW
            | EventMask::LEAVE_WINDOW | EventMask::POINTER_MOTION | EventMask::FOCUS_CHANGE;
        let wall = CreateWindowAux::new().background_pixel(pixel).event_mask(EventMask::EXPOSURE);
        self.new_window(self.wall, self.screen, false, &wall, "Protein wallpaper")?;
        let back = if self.panel_depth == 32 { 0 } else { pixel };
        let aux = CreateWindowAux::new().background_pixel(back).event_mask(keys).cursor(self.cursors[0]);
        self.new_window(self.panel, p, true, &aux, "Protein wallpaper code box")?;
        self.panel_gc = self.c.generate_id()?;
        self.c.create_gc(self.panel_gc, self.panel, &CreateGCAux::new().graphics_exposures(0))?;
        // Clicks on the wallpaper go to whatever is behind it.
        self.c.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, self.wall, 0, 0, &[])?;
        self.c.map_window(self.wall)?;
        self.c.configure_window(self.wall, &ConfigureWindowAux::new().stack_mode(StackMode::BELOW))?;
        if self.cfg.desktop.field {
            self.c.map_window(self.panel)?;
        }
        self.shape_panel()?;
        Ok(())
    }

    /// Make a window that sits with the desktop. `front` ones go over the icons
    /// and may take the keyboard.
    fn new_window(&self, w: Window, r: Rect, front: bool, aux: &CreateWindowAux, name: &str) -> Res<()> {
        let (depth, visual, aux) = if front {
            (self.panel_depth, self.panel_visual, aux.colormap(self.panel_cmap).border_pixel(0))
        } else {
            (self.depth, x11rb::COPY_FROM_PARENT, *aux)
        };
        self.c.create_window(
            depth, w, self.root, r.x as i16, r.y as i16, r.w as u16, r.h as u16, 0, WindowClass::INPUT_OUTPUT, visual, &aux,
        )?;
        let a = &self.a;
        let set = |p: Atom, t: Atom, v: &[u32]| self.c.change_property32(PropMode::REPLACE, w, p, t, v);
        set(a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM.into(), &[a._NET_WM_WINDOW_TYPE_DESKTOP])?;
        // GNOME puts "below" windows one layer above plain desktop windows.
        // So the code box is marked "below" and always sits over the icons.
        let mut state = vec![a._NET_WM_STATE_STICKY, a._NET_WM_STATE_SKIP_TASKBAR, a._NET_WM_STATE_SKIP_PAGER];
        if front {
            state.push(a._NET_WM_STATE_BELOW);
        }
        set(a._NET_WM_STATE, AtomEnum::ATOM.into(), &state)?;
        set(a._NET_WM_DESKTOP, AtomEnum::CARDINAL.into(), &[u32::MAX])?;
        // Says "I have no border or shadow", so GNOME does not add one.
        set(a._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL.into(), &[0, 0, 0, 0])?;
        set(a._NET_WM_PID, AtomEnum::CARDINAL.into(), &[std::process::id()])?;
        set(a.WM_PROTOCOLS, AtomEnum::ATOM.into(), &[a.WM_DELETE_WINDOW])?;
        // Fixed position chosen by us, fixed size.
        let (x, y, ww, hh) = (r.x as u32, r.y as u32, r.w as u32, r.h as u32);
        set(AtomEnum::WM_NORMAL_HINTS.into(), AtomEnum::WM_SIZE_HINTS.into(), &[0xf, x, y, ww, hh, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        set(AtomEnum::WM_HINTS.into(), AtomEnum::WM_HINTS.into(), &[1, front as u32, 0, 0, 0, 0, 0, 0, 0])?;
        self.c.change_property8(PropMode::REPLACE, w, a._NET_WM_NAME, a.UTF8_STRING, name.as_bytes())?;
        self.c.change_property8(PropMode::REPLACE, w, AtomEnum::WM_CLASS, AtomEnum::STRING, b"ascii-protein-wallpaper\0Ascii-protein-wallpaper\0")?;
        Ok(())
    }

    fn cursor(&self, glyph: u16) -> Res<Cursor> {
        let (f, cur) = (self.c.generate_id()?, self.c.generate_id()?);
        self.c.open_font(f, b"cursor")?;
        self.c.create_glyph_cursor(cur, f, f, glyph, glyph + 1, 0xffff, 0xffff, 0xffff, 0, 0, 0)?;
        self.c.close_font(f)?;
        Ok(cur)
    }

    /// The panel only covers its text, so it never blocks more desktop than needed.
    fn shape_panel(&mut self) -> Res<()> {
        let r = self.panel_rect();
        let rect = if self.menu > 0.0 || self.editing {
            // Stays clickable until the menu has faded completely.
            Rectangle { x: 0, y: 0, width: r.w as u16, height: r.h as u16 }
        } else {
            let n = self.field_text().chars().count().clamp(8, FIELD_CHARS) + 1;
            let w = (n * self.small.w) as i32;
            let x = if self.at_right() { r.w - w } else { 0 };
            Rectangle { x: x as i16, y: self.code_y() as i16, width: w as u16, height: (r.h - r.h / 2) as u16 }
        };
        let key = Some((rect.x, rect.y, rect.width, rect.height));
        if self.panel_shape == key {
            return Ok(());
        }
        self.panel_shape = key;
        for k in [shape::SK::BOUNDING, shape::SK::INPUT] {
            self.c.shape_rectangles(shape::SO::SET, k, ClipOrdering::UNSORTED, self.panel, 0, 0, &[rect])?;
        }
        Ok(())
    }

    /// Redo everything that depends on settings or screen size.
    fn rebuild(&mut self) -> Res<()> {
        match Face::for_protein(&self.cfg.text, self.dpi) {
            Ok(f) => self.face = f,
            Err(e) => self.say(&e),
        }
        if let Ok(f) = Face::new(&self.cfg.text.font, 12.0 * self.dpi, 1.0, 1.15) {
            self.small = f;
        }
        self.glyphs = self.face.glyph_set(&self.cfg.text.characters);
        let bg = self.cfg.background();
        let s = self.screen;
        self.canvas = Canvas::new(s.w as usize, s.h as usize, bg);
        let pixel = (bg.0 as u32) << 16 | (bg.1 as u32) << 8 | bg.2 as u32;
        for w in [self.wall, self.panel] {
            let pixel = if w == self.panel && self.panel_depth == 32 { 0 } else { pixel };
            self.c.change_window_attributes(w, &ChangeWindowAttributesAux::new().background_pixel(pixel))?;
        }
        let p = self.panel_rect();
        let at = |r: Rect| ConfigureWindowAux::new().x(r.x).y(r.y).width(r.w as u32).height(r.h as u32);
        self.c.configure_window(self.wall, &at(s))?;
        self.c.configure_window(self.panel, &at(p))?;
        if self.cfg.desktop.field {
            self.c.map_window(self.panel)?;
        } else {
            self.c.unmap_window(self.panel)?;
        }
        let (cols, rows) = (self.area.w as usize / self.face.w, self.area.h as usize / self.face.h);
        self.view = self.cfg.engine_view(cols.max(1), rows.max(1), (self.face.w as f32, self.face.h as f32), (self.area.w as f32, self.area.h as f32));
        self.view.axis = self.axis;
        self.word_x.clear();
        self.held = None;
        self.shown = vec![BLANK; cols.max(1) * rows.max(1)];
        self.renderer.reset();
        self.draw_info();
        self.paint_frame(false)?;
        self.send(s)?;
        self.shape_panel()?;
        self.panel_dirty = true;
        self.arrange_redraw();
        Ok(())
    }

    // ---- choosing and loading proteins ----

    fn choose(&mut self) {
        let code = if self.cfg.daily { daily::for_day(daily::day()).code.to_string() } else { self.cfg.pdb.clone() };
        if code != self.wanted {
            self.retry = None;
            self.fetch(code);
        }
    }

    fn fetch(&mut self, code: String) {
        self.job += 1;
        self.wanted = code.clone();
        self.loading = Some(code.clone());
        self.loading_since = Instant::now();
        self.panel_dirty = true;
        let (tx, job) = (self.tx.clone(), self.job);
        std::thread::spawn(move || {
            // A strange file must never take the wallpaper down.
            let r = std::panic::catch_unwind(|| fetch::load(&code))
                .unwrap_or_else(|_| Err(fetch::Error::Other("could not read this entry".into())));
            let _ = tx.send((job, code, r));
        });
    }

    fn loaded(&mut self, code: String, r: Result<Model, fetch::Error>) {
        self.loading = None;
        self.panel_dirty = true;
        match r {
            Ok(m) => {
                self.retry = None;
                if let Some(n) = &m.note {
                    self.say(&n.clone());
                }
                if self.cfg.color.mode == "plddt" && !m.has_plddt {
                    self.say("no pLDDT here: use an AF- code");
                }
                self.next = Some(m);
            }
            Err(e) => {
                self.say(&format!("{code}: {e}"));
                // Keep trying quietly, waiting longer each time.
                if matches!(e, fetch::Error::Offline) {
                    let n = self.retry.map_or(0, |r| r.1) + 1;
                    self.retry = Some((Instant::now() + Duration::from_secs(20 << n.min(5)), n));
                }
                if self.model.is_none() && self.next.is_none() {
                    self.next = Some(fetch::built_in());
                }
            }
        }
    }

    fn say(&mut self, s: &str) {
        self.message = Some((s.to_string(), Instant::now() + Duration::from_secs(5)));
        self.panel_dirty = true;
    }

    fn apply(&mut self, changes: &[(&str, &str)]) -> Res<()> {
        let held = std::mem::take(&mut self.unsaved);
        let mut all: Vec<(&str, &str)> = held.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        all.extend(changes);
        match Config::save(&all) {
            Ok(c) => self.use_config(c)?,
            Err(e) => self.say(&e),
        }
        self.cfg_seen = mtime();
        Ok(())
    }

    /// Remember a change already made to `self.cfg`; it is written once things settle.
    fn later(&mut self, key: &str, value: String) {
        self.unsaved.retain(|(k, _)| k != key);
        self.unsaved.push((key.into(), value));
        self.save_at = Instant::now() + Duration::from_millis(600);
        self.panel_dirty = true;
    }

    fn save_now(&mut self) -> Res<()> {
        if self.unsaved.is_empty() { Ok(()) } else { self.apply(&[]) }
    }

    /// Show a change of position, turn or size, without redoing everything.
    fn reframe(&mut self) {
        self.view = self.cfg.engine_view(self.view.cols, self.view.rows, self.view.cell, self.view.area);
        self.view.axis = self.axis;
        self.repaint = true;
    }

    fn use_config(&mut self, c: Config) -> Res<()> {
        self.cfg_error = None;
        self.panel_dirty = true;
        if c != self.cfg {
            self.cfg = c;
            self.measure()?;
            self.rebuild()?;
            self.choose();
        }
        Ok(())
    }

    // ---- wallpaper drawing ----

    /// Swinging back to the pose before spinning about another axis.
    fn unwinding(&self) -> bool {
        self.model.is_some() && self.axis != self.cfg.axis() && self.arrange.is_none()
    }

    fn fps(&self) -> f32 {
        if self.unwinding() {
            return self.cfg.motion.fps.max(30.0);
        }
        self.cfg.motion.fps
    }

    /// Does anything on the wallpaper need to change next frame?
    fn moving(&self) -> bool {
        let fading = self.next.is_some() || (self.model.is_some() && self.fade < 1.0);
        let turning = self.model.is_some() && self.cfg.motion.mode != "still" && self.cfg.motion.speed != 0.0;
        fading || (self.unwinding() && !self.paused) || (turning && !self.paused && self.arrange.is_none())
    }

    fn step(&mut self, dt: f32) -> Res<()> {
        if self.next.is_some() {
            self.fade = if self.model.is_some() && !self.paused { self.fade - dt / 0.6 } else { 0.0 };
            if self.fade <= 0.0 {
                self.fade = 0.0;
                self.model = self.next.take();
                self.renderer.reset();
                self.angle = 0.0;
                self.clock = 0.0;
                let changed = self.draw_info();
                self.arrange_redraw();
                self.send(changed)?;
                self.panel_dirty = true;
            }
        } else if self.fade < 1.0 {
            self.fade = if self.paused { 1.0 } else { (self.fade + dt / 1.2).min(1.0) };
        }
        let speed = self.cfg.motion.speed.to_radians();
        if self.unwinding() {
            // The short way round.
            use std::f32::consts::{PI, TAU};
            self.angle = (self.angle + PI).rem_euclid(TAU) - PI;
            let step = (self.angle.abs() * 5.0 + 0.5) * dt;
            if self.angle.abs() > step {
                self.angle -= step * self.angle.signum();
                return self.paint_frame(true);
            }
            (self.angle, self.clock, self.axis) = (0.0, 0.0, self.cfg.axis());
            self.view.axis = self.axis;
        }
        match if self.arrange.is_some() { "still" } else { self.cfg.motion.mode.as_str() } {
            "spin" => self.angle = (self.angle + speed * dt) % std::f32::consts::TAU,
            "sway" => {
                // 30 degrees each way, easing at the ends.
                const REACH: f32 = 0.52;
                self.clock += dt;
                self.angle = REACH * (self.clock * speed / REACH).sin();
            }
            _ => {}
        }
        self.paint_frame(true)
    }

    /// Draw the protein and send only the parts of the screen that changed.
    fn paint_frame(&mut self, send: bool) -> Res<()> {
        self.repaint = false;
        self.painted = Instant::now();
        let Some(m) = &self.model else { return Ok(()) };
        self.renderer.draw(m, &self.view, &self.glyphs, self.angle, self.fade);
        let (fw, fh, cols) = (self.face.w, self.face.h, self.view.cols);
        let bg = self.cfg.background();
        for row in 0..self.view.rows {
            let mut span: Option<(usize, usize)> = None;
            for col in 0..cols {
                let i = row * cols + col;
                let cell = self.renderer.frame.cells[i];
                let (x, y) = (self.area.x as usize + col * fw, self.area.y as usize + row * fh);
                if cell != self.shown[i] {
                    self.shown[i] = cell;
                    self.canvas.put(&mut self.face, x, y, cell.ch as char, cell.rgb, bg);
                    self.info.blend(&mut self.canvas, Rect { x: x as i32, y: y as i32, w: fw as i32, h: fh as i32 });
                    if let Some(a) = &mut self.arrange {
                        a.cell(&mut self.face, x, y, cell);
                    }
                    span = Some((span.map_or(col, |s| s.0), col + 1));
                }
            }
            if let (true, Some((a, b))) = (send, span) {
                self.send(Rect {
                    x: self.area.x + (a * fw) as i32, y: self.area.y + (row * fh) as i32,
                    w: ((b - a) * fw) as i32, h: fh as i32,
                })?;
                self.arrange_send(Rect {
                    x: self.area.x + (a * fw) as i32, y: self.area.y + (row * fh) as i32,
                    w: ((b - a) * fw) as i32, h: fh as i32,
                })?;
            }
        }
        Ok(())
    }

    fn send(&self, r: Rect) -> Res<()> {
        self.put(self.wall, self.gc, self.depth, &self.canvas, r)
    }

    fn put(&self, win: Window, gc: Gcontext, depth: u8, cv: &Canvas, r: Rect) -> Res<()> {
        let r = r.intersect(Rect { x: 0, y: 0, w: cv.w as i32, h: cv.h as i32 });
        if r.w <= 0 || r.h <= 0 {
            return Ok(());
        }
        let row_bytes = r.w as usize * 4;
        let max_rows = ((self.c.maximum_request_bytes() - 64) / row_bytes).max(1) as i32;
        let mut y = r.y;
        while y < r.y + r.h {
            let n = max_rows.min(r.y + r.h - y);
            let mut data = Vec::with_capacity(row_bytes * n as usize);
            for yy in y..y + n {
                let s = (yy as usize * cv.w + r.x as usize) * 4;
                data.extend_from_slice(&cv.px[s..s + row_bytes]);
            }
            self.c.put_image(ImageFormat::Z_PIXMAP, win, gc, r.w as u16, n as u16, r.x as i16, y as i16, 0, depth, &data)?;
            y += n;
        }
        Ok(())
    }

    /// Draw the text about the protein. Returns the part of the picture that
    /// changed; the caller sends it once the protein is in place behind it.
    fn draw_info(&mut self) -> Rect {
        let bg = self.cfg.background();
        let old = std::mem::take(&mut self.info).r;
        self.canvas.fill(old.x.max(0) as usize, old.y.max(0) as usize, old.w.max(0) as usize, old.h.max(0) as usize, bg);
        // Put back the protein that was behind the old text.
        let (cw, ch) = (self.face.w, self.face.h);
        for (i, cell) in self.shown.iter().enumerate().filter(|(_, c)| c.ch != b' ') {
            let (x, y) = (self.area.x as usize + i % self.view.cols * cw, self.area.y as usize + i / self.view.cols * ch);
            let c = old.intersect(Rect { x: x as i32, y: y as i32, w: cw as i32, h: ch as i32 });
            if c.w > 0 && c.h > 0 {
                self.canvas.put(&mut self.face, x, y, cell.ch as char, cell.rgb, bg);
            }
        }
        let Some(m) = &self.model else { return old };
        if !self.cfg.info.show {
            return old;
        }
        let i = &self.cfg.info;
        let pick = daily::about(&m.info.accession);
        let fallback_name = if m.info.name.is_empty() { m.info.title.clone() } else { m.info.name.clone() };
        let name = pick.as_ref().map_or(fallback_name, |p| p.name.to_string());
        let note = pick.as_ref().map_or(m.info.title.clone(), |p| p.note.to_string());
        let mut lines: Vec<(String, f32)> = vec![];
        if i.name {
            lines.push((cut(&name, 48), 0.80));
        }
        let mut sub = vec![];
        if i.accession {
            sub.push(m.info.accession.clone());
        }
        if i.organism && !m.info.organism.is_empty() {
            sub.push(cut(&m.info.organism, 40));
        }
        if !sub.is_empty() {
            lines.push((sub.join("  "), 0.56));
        }
        if i.description && !note.is_empty() && note != name {
            lines.extend(wrap(&note, 48, 3).into_iter().map(|l| (l, 0.46)));
        }
        let (fw, fh) = (self.small.w as i32, self.small.h as i32);
        let wide = lines.iter().map(|l| l.0.chars().count()).max().unwrap_or(0) as i32 * fw;
        let tall = lines.len() as i32 * fh;
        let pad = (24.0 * self.dpi) as i32;
        let a = self.area;
        let right = i.corner.ends_with("right");
        // Leave room for the code box when they share a corner.
        let lift = if i.corner == self.cfg.desktop.field_corner && self.cfg.desktop.field { self.panel_rect().h + fh } else { 0 };
        let r = Rect {
            x: if right { a.x + a.w - pad - wide } else { a.x + pad },
            y: if i.corner.starts_with("top") { a.y + pad + lift } else { a.y + a.h - pad - tall - lift },
            w: wide, h: tall,
        };
        let ink = self.cfg.ink();
        let mut info = Overlay::new(r);
        for (n, (text, k)) in lines.iter().enumerate() {
            let x = if right { r.x + r.w - text.chars().count() as i32 * fw } else { r.x };
            let y = r.y + n as i32 * fh;
            info.text(&mut self.small, x, y, text, bg.mix(ink, *k));
        }
        // Cover both old and new text when this is sent to the screen.
        info.blend(&mut self.canvas, r);
        self.info = info;
        if old.w <= 0 {
            return r;
        }
        let (x, y) = (old.x.min(r.x), old.y.min(r.y));
        Rect { x, y, w: (old.x + old.w).max(r.x + r.w) - x, h: (old.y + old.h).max(r.y + r.h) - y }
    }

    // ---- panel ----

    fn field_text(&self) -> String {
        if self.editing {
            return format!("> {}_", self.typed);
        }
        if let Some((m, _)) = &self.message {
            return format!("> {}", cut(m, FIELD_CHARS - 3));
        }
        if let Some(e) = &self.cfg_error {
            return cut(&format!("> settings: {e}"), FIELD_CHARS);
        }
        // Quick loads would only make the code flicker.
        if let Some(c) = self.loading.as_ref().filter(|_| self.loading_since.elapsed() > LOADING_NOTE) {
            return format!("> {c} ...");
        }
        let code = self.model.as_ref().map_or("", |m| m.info.accession.as_str());
        format!("> {code}")
    }

    /// Menu words on the current page.
    fn words(&self) -> Vec<(String, Action)> {
        let on = |b: bool| if b { "on" } else { "off" };
        let c = &self.cfg;
        match self.page {
            // Nothing here swaps the protein, and the words nearest the code
            // are harmless, so a missed click on the code costs little.
            Page::Main => vec![
                (format!("info {}", on(c.info.show)), Action::Info),
                (c.motion.mode.clone(), Action::Motion),
                (format!("speed {:.0}", c.motion.speed), Action::Speed),
                (format!("detail {:.0}", 17.0 - c.text.size), Action::Detail),
                (format!("zoom {:.0}", c.view.size * 100.0), Action::Zoom),
                // "hydrophobicity" is shortened so the row stays compact.
                (format!("color {}", c.color.mode.trim_end_matches("ity")), Action::Color),
                ("arrange".into(), Action::Arrange),
                (if self.sure.is_some() { "sure?" } else { "reset" }.into(), Action::Reset),
                ("more".into(), Action::More),
            ],
            Page::More => vec![
                ("back".into(), Action::Back),
                (format!("axis {}", c.motion.axis), Action::Axis),
                (format!("style {}", c.view.style), Action::Style),
                (format!("daily {}", on(c.daily)), Action::Daily),
                ("random".into(), Action::Random),
            ],
        }
    }

    /// Where each word belongs, in pixels: always the same gap between words.
    fn word_spots(&self, words: &[(String, Action)]) -> Vec<f32> {
        let len = |w: &(String, Action)| w.0.chars().count() + 3;
        let total = words.iter().map(len).sum::<usize>() - 3;
        let mut x = if self.at_right() { PANEL_CHARS.saturating_sub(total) } else { 0 };
        words.iter().map(|w| { let at = x; x += len(w); (at * self.small.w) as f32 }).collect()
    }

    /// The menu word under this point.
    fn hit(&self, x: i32, y: i32) -> Option<(Rect, Action)> {
        if let Some((hx, hy, r, act)) = self.held {
            if (x - hx).abs() <= 6 && (y - hy).abs() <= 6 {
                return Some((r, act));
            }
        }
        self.actions.iter().find(|a| a.0.has(x, y)).copied()
    }

    /// Change a numbered menu word by one step up or down.
    fn nudge(&mut self, act: Action, dir: f32) -> Res<()> {
        match act {
            Action::Speed => {
                let v = (self.cfg.motion.speed.round() + dir).clamp(-30.0, 30.0);
                self.cfg.motion.speed = v;
                self.later("motion.speed", format!("{v:.1}"));
            }
            Action::Detail => {
                let v = detail_size(((17.0 - self.cfg.text.size).round() + dir).clamp(1.0, 10.0));
                if v != self.cfg.text.size {
                    self.cfg.text.size = v;
                    self.later("text.size", format!("{v:.1}"));
                    self.rebuild()?;
                }
            }
            Action::Zoom => {
                let v = ((self.cfg.view.size + 0.02 * dir) * 100.0).round().clamp(20.0, 160.0) / 100.0;
                self.cfg.view.size = v;
                self.later("view.size", format!("{v:.2}"));
                self.reframe();
            }
            _ => {}
        }
        Ok(())
    }

    fn go(&mut self, page: Page) {
        self.page = page;
        self.sure = None;
        self.glow = [0.0; 10];
        self.actions.clear();
        self.word_x.clear();
        self.held = None;
        self.panel_dirty = true;
    }

    /// What is under the pointer: a menu word, or the code line.
    fn pointed(&self) -> (Option<Action>, bool) {
        let (x, y) = self.pointer;
        if !self.hover {
            return (None, false);
        }
        let act = self.hit(x, y).map(|a| a.1);
        (act, self.on_code_line(y))
    }

    fn code_target(&self) -> f32 {
        if self.editing || self.pointed().1 {
            BRIGHT
        } else if self.message.is_some() || self.cfg_error.is_some() {
            0.82
        } else {
            REST + (OPEN - REST) * ease(self.menu)
        }
    }

    /// Advance all fades. Returns true while something is still changing.
    fn animate_panel(&mut self) -> Res<bool> {
        let now = Instant::now();
        // After an idle spell the first step must not jump.
        let dt = now.duration_since(self.panel_clock).as_secs_f32().min(0.04);
        self.panel_clock = now;
        if self.hover || self.editing {
            self.menu_until = now + MENU_HOLD;
        }
        let show = now < self.menu_until;
        let before = (self.menu, self.glow, self.code_light);
        self.menu = (self.menu + if show { dt / MENU_IN } else { -dt / MENU_OUT }).clamp(0.0, 1.0);
        // A hidden menu opens on its first page next time.
        if self.menu == 0.0 {
            self.page = Page::Main;
            self.sure = None;
            self.word_x.clear();
            self.held = None;
        }
        if self.sure.is_some_and(|t| t < now) {
            self.sure = None;
            self.panel_dirty = true;
        }
        let (act, _) = self.pointed();
        let list = self.words();
        let spots = self.word_spots(&list);
        let mut sliding = false;
        if self.word_x.len() == spots.len() {
            for (x, to) in self.word_x.iter_mut().zip(&spots) {
                sliding |= x != to;
                *x += (to - *x) * (1.0 - (-dt / 0.06).exp());
                if (to - *x).abs() < 0.5 {
                    *x = *to;
                }
            }
        } else {
            self.word_x = spots;
        }
        let words = list.into_iter().map(|w| w.1);
        for (g, w) in self.glow.iter_mut().zip(words) {
            glide(g, (act == Some(w)) as u8 as f32, dt);
        }
        let target = self.code_target();
        glide(&mut self.code_light, target, dt);
        let changed = sliding || before != (self.menu, self.glow, self.code_light);
        self.panel_dirty |= changed;

        let want = match self.pointed() {
            (Some(_), _) => 2,
            (None, true) => 1,
            _ => 0,
        };
        if want != self.cursor_now {
            self.cursor_now = want;
            self.c.change_window_attributes(self.panel, &ChangeWindowAttributesAux::new().cursor(self.cursors[want]))?;
        }
        Ok(changed)
    }

    fn draw_panel(&mut self) -> Res<()> {
        self.panel_dirty = false;
        self.shape_panel()?;
        let r = self.panel_rect();
        let black = Rgb(0, 0, 0);
        // Drawn first as plain strength, 0 to 255, then turned into colour.
        let level = |k: f32| { let v = (k.clamp(0.0, 1.0) * 255.0).round() as u8; Rgb(v, v, v) };
        let mut cv = Canvas::new(r.w as usize, r.h as usize, black);
        let fw = self.small.w;
        let shown = ease(self.menu);
        let (right, menu_y, code_y) = (self.at_right(), self.menu_y(), self.code_y());
        self.actions.clear();
        if self.menu > 0.0 {
            let words = self.words();
            let spots = self.word_spots(&words);
            let now = if self.word_x.len() == spots.len() { self.word_x.clone() } else { spots.clone() };
            for (i, (t, act)) in words.into_iter().enumerate() {
                let k = (OPEN + (BRIGHT - OPEN) * self.glow[i]) * shown;
                let x = now[i].round().max(0.0) as usize;
                // A word that grew shows its end once its neighbour has moved away.
                let room = now.get(i + 1).map_or(usize::MAX, |n| ((n.round() as usize).saturating_sub(x) / fw).max(1) - 1);
                let part: String = t.chars().take(room).collect();
                cv.text(&mut self.small, x, menu_y as usize + 2, &part, level(k), black);
                // Hit areas meet halfway between words.
                let gap = 1.5 * fw as f32;
                let left = (spots[i] - gap).max(0.0);
                let end = spots[i] + (t.chars().count() * fw) as f32 + gap;
                self.actions.push((Rect { x: left as i32, y: menu_y, w: (end - left) as i32, h: r.h / 2 }, act));
            }
        }
        let t = self.field_text();
        let y = code_y as usize + 2;
        let hint = "PDB code, then Enter";
        let empty = self.editing && self.typed.is_empty();
        let len = t.chars().count() + if empty { hint.len() + 1 } else { 0 };
        let x0 = if right { PANEL_CHARS.saturating_sub(len) * fw } else { 0 };
        cv.text(&mut self.small, x0, y, &t, level(self.code_light), black);
        if empty {
            cv.text(&mut self.small, x0 + 4 * fw, y, hint, level(0.38), black);
        }
        let (bg, ink) = (self.cfg.background(), self.cfg.ink());
        let glass = self.panel_depth == 32;
        for p in cv.px.chunks_exact_mut(4) {
            let a = p[0] as u32;
            let c = if glass {
                let m = |v: u8| ((v as u32 * a + 127) / 255) as u8;
                [m(ink.2), m(ink.1), m(ink.0), a as u8]
            } else {
                let m = bg.mix(ink, a as f32 / 255.0);
                [m.2, m.1, m.0, 255]
            };
            p.copy_from_slice(&c);
        }
        self.put(self.panel, self.panel_gc, self.panel_depth, &cv, Rect { x: 0, y: 0, w: r.w, h: r.h })
    }

    fn stop_editing(&mut self) {
        self.editing = false;
        self.typed.clear();
        self.panel_dirty = true;
    }

    fn click(&mut self, e: ButtonPressEvent) -> Res<()> {
        let (x, y) = (e.event_x as i32, e.event_y as i32);
        self.hover = true;
        self.pointer = (x, y);
        let hit = self.hit(x, y);
        if let (4 | 5, Some((zone, act))) = (e.detail, hit) {
            self.held = Some((x, y, zone, act));
            return self.nudge(act, if e.detail == 4 { 1.0 } else { -1.0 });
        }
        if e.detail != 1 {
            return Ok(());
        }
        if self.on_code_line(y) {
            self.editing = true;
            self.typed.clear();
            self.message = None;
            self.panel_dirty = true;
            self.c.set_input_focus(InputFocus::PARENT, self.panel, e.time)?;
            return Ok(());
        }
        let Some((zone, act)) = hit else { return Ok(()) };
        self.held = Some((x, y, zone, act));
        if act != Action::Reset {
            self.sure = None;
        }
        let cycle = |list: &[&str], now: &str| {
            let i = list.iter().position(|m| *m == now).unwrap_or(0);
            list[(i + 1) % list.len()].to_string()
        };
        match act {
            Action::Color => {
                // Skip modes that mean nothing for this protein.
                let plddt = self.model.as_ref().is_some_and(|m| m.has_plddt);
                let list: Vec<&str> = MODES.iter().copied().filter(|m| *m != "plddt" || plddt).collect();
                let next = cycle(&list, &self.cfg.color.mode);
                self.apply(&[("color.mode", &next)])
            }
            Action::Motion => {
                let next = cycle(&["spin", "sway", "still"], &self.cfg.motion.mode);
                self.apply(&[("motion.mode", &next)])
            }
            Action::Axis => {
                let next = cycle(&AXES, &self.cfg.motion.axis);
                self.apply(&[("motion.axis", &next)])
            }
            Action::Style => {
                let next = cycle(&["auto", "sticks", "spheres"], &self.cfg.view.style);
                self.apply(&[("view.style", &next)])
            }
            Action::Daily => {
                // Turning it off keeps today's protein on screen.
                let now = self.wanted.clone();
                if self.cfg.daily {
                    self.apply(&[("daily", "false"), ("pdb", &now)])
                } else {
                    self.apply(&[("daily", "true")])
                }
            }
            Action::Random => self.show_random(),
            Action::Info => self.apply(&[("info.show", if self.cfg.info.show { "false" } else { "true" })]),
            Action::More => Ok(self.go(Page::More)),
            Action::Back => Ok(self.go(Page::Main)),
            // Left half lowers, right half raises.
            Action::Speed | Action::Detail | Action::Zoom => {
                self.nudge(act, if x < zone.x + zone.w / 2 { -1.0 } else { 1.0 })
            }
            Action::Arrange => self.start_arrange(),
            Action::Reset => {
                if self.sure.take().is_none() {
                    self.sure = Some(Instant::now() + Duration::from_secs(3));
                    self.panel_dirty = true;
                    return Ok(());
                }
                let d = Config::default();
                self.unsaved.clear();
                let n = |v: f32| format!("{v:?}");
                self.apply(&[
                    ("view.x", &n(d.view.x)), ("view.y", &n(d.view.y)), ("view.size", &n(d.view.size)),
                    ("view.yaw", &n(d.view.yaw)), ("view.roll", &n(d.view.roll)), ("view.pitch", "auto"),
                    ("motion.speed", &n(d.motion.speed)), ("motion.axis", &d.motion.axis), ("text.size", &n(d.text.size)),
                    ("desktop.field_corner", &d.desktop.field_corner),
                ])
            }
        }
    }

    fn show_random(&mut self) -> Res<()> {
        let pick = daily::random(&self.wanted);
        self.message = None;
        self.apply(&[("pdb", pick.code), ("daily", "false")])
    }

    fn key(&mut self, e: KeyPressEvent) -> Res<()> {
        if !self.editing && self.arrange.is_none() {
            return Ok(());
        }
        let state = u16::from(e.state);
        let shift = state & 1 != 0;
        let i = (e.detail - self.min_key) as usize * self.keys_per;
        let sym = |k: usize| self.keys.get(i + k).copied().unwrap_or(0);
        let sym = if shift && sym(1) != 0 { sym(1) } else { sym(0) };
        if self.arrange.is_some() {
            return self.arrange_key(sym);
        }
        self.panel_dirty = true;
        if state & 4 != 0 {
            if matches!(sym, 0x76 | 0x56) {
                self.c.convert_selection(self.panel, self.a.CLIPBOARD, self.a.UTF8_STRING, self.a.PROTEIN_PASTE, e.time)?;
            }
            return Ok(());
        }
        match sym {
            0xff0d | 0xff8d => {
                let t = std::mem::take(&mut self.typed);
                self.stop_editing();
                if t.trim().eq_ignore_ascii_case("daily") {
                    return self.apply(&[("daily", "true")]);
                }
                if t.trim().eq_ignore_ascii_case("random") {
                    return self.show_random();
                }
                if t.trim().eq_ignore_ascii_case("arrange") {
                    return self.start_arrange();
                }
                if t.trim().is_empty() {
                    return Ok(());
                }
                match fetch::normalize(&t) {
                    None => self.say(&format!("{}: not a PDB code", cut(t.trim(), 14))),
                    Some(code) => {
                        // Asking again for the same code means "try again".
                        self.wanted.clear();
                        self.apply(&[("pdb", &code), ("daily", "false")])?;
                        self.choose();
                    }
                }
            }
            0xff1b => self.stop_editing(),
            0xff08 => {
                self.typed.pop();
            }
            // Number pad digits.
            0xffb0..=0xffb9 => self.typed.push((b'0' + (sym - 0xffb0) as u8) as char),
            0x20..=0x7e if self.typed.len() < 20 => self.typed.push(sym as u8 as char),
            _ => {}
        }
        Ok(())
    }

    fn pasted(&mut self, e: SelectionNotifyEvent) -> Res<()> {
        if e.property == x11rb::NONE || !self.editing {
            return Ok(());
        }
        let r = self.c.get_property(true, self.panel, e.property, AtomEnum::ANY, 0, 64)?.reply()?;
        let t = String::from_utf8_lossy(&r.value).into_owned();
        self.typed.extend(t.trim().chars().filter(|c| c.is_ascii_graphic()).take(20));
        self.typed.truncate(20);
        self.panel_dirty = true;
        Ok(())
    }

    // ---- getting along with the desktop ----

    /// True for desktop-type windows, such as the desktop icons.
    fn is_desktop(&mut self, w: Window) -> bool {
        if let Some(&d) = self.wm_types.get(&w) {
            return d;
        }
        let d = self.prop32(w, self.a._NET_WM_WINDOW_TYPE).contains(&self.a._NET_WM_WINDOW_TYPE_DESKTOP);
        if self.wm_types.len() > 500 {
            self.wm_types.clear();
        }
        self.wm_types.insert(w, d);
        d
    }

    /// Wallpaper below the desktop icons, code box above them.
    fn restack(&mut self) -> Res<()> {
        let list = self.prop32(self.root, self.a._NET_CLIENT_LIST_STACKING);
        let spot = |w: Window| list.iter().position(|&x| x == w);
        let (Some(wp), pp) = (spot(self.wall), spot(self.panel)) else { return Ok(()) };
        if self.last_stack.elapsed() < Duration::from_millis(200) {
            return Ok(());
        }
        self.last_stack = Instant::now();
        let over = self.arrange.as_ref().map_or(x11rb::NONE, |a| a.win);
        let others: Vec<(usize, Window)> =
            list.iter().copied().enumerate().filter(|&(_, w)| w != self.wall && w != self.panel && w != over && self.is_desktop(w)).collect();
        if others.iter().any(|o| o.0 < wp) || pp.is_some_and(|p| p < wp) {
            self.c.configure_window(self.wall, &ConfigureWindowAux::new().stack_mode(StackMode::BELOW))?;
        }
        if over != x11rb::NONE {
            // The arrange layer goes over everything else on the desktop.
            if spot(over).is_some_and(|o| pp.is_some_and(|p| p > o) || others.iter().any(|x| x.0 > o)) {
                self.c.configure_window(over, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
            }
        } else if let Some(p) = pp {
            if let Some(top) = others.iter().rev().find(|o| o.0 > p) {
                self.c.configure_window(self.panel, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
                // Some window managers ignore the line above but honour this.
                let ev = ClientMessageEvent::new(32, self.panel, self.a._NET_RESTACK_WINDOW, [2, top.1, u32::from(StackMode::ABOVE), 0, 0]);
                self.c.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev)?;
            }
        }
        Ok(())
    }

    /// Is the protein hidden (screen off, or windows on top of it)?
    fn hidden(&mut self) -> bool {
        if self.model.is_none() || !self.cfg.desktop.pause_when_covered || self.arrange.is_some() {
            return false;
        }
        if let Some(i) = self.c.dpms_info().ok().and_then(|r| r.reply().ok()) {
            if i.state && u16::from(i.power_level) != 0 {
                return true;
            }
        }
        if let Some(i) = self.c.screensaver_query_info(self.root).ok().and_then(|r| r.reply().ok()) {
            if i.state == 1 {
                return true;
            }
        }
        if self.prop32(self.root, self.a._NET_SHOWING_DESKTOP).first() == Some(&1) {
            return false;
        }
        let (c0, r0, c1, r1) = self.renderer.bounds;
        let (fw, fh) = (self.face.w as i32, self.face.h as i32);
        let spot = Rect {
            x: self.area.x + c0 as i32 * fw, y: self.area.y + r0 as i32 * fh,
            w: (c1.saturating_sub(c0)) as i32 * fw, h: (r1.saturating_sub(r0)) as i32 * fh,
        };
        if spot.w <= 0 || spot.h <= 0 {
            return false;
        }
        let desk = self.prop32(self.root, self.a._NET_CURRENT_DESKTOP).first().copied();
        let mut covers = vec![];
        for w in self.prop32(self.root, self.a._NET_CLIENT_LIST_STACKING) {
            if w == self.wall || w == self.panel || self.is_desktop(w) {
                continue;
            }
            let d = self.prop32(w, self.a._NET_WM_DESKTOP).first().copied();
            if (d.is_some() && d != desk && d != Some(u32::MAX)) || self.prop32(w, self.a._NET_WM_STATE).contains(&self.a._NET_WM_STATE_HIDDEN) {
                continue;
            }
            let (Ok(g), Ok(t)) = (self.c.get_geometry(w), self.c.translate_coordinates(w, self.root, 0, 0)) else { continue };
            let (Ok(g), Ok(t)) = (g.reply(), t.reply()) else { continue };
            let mut r = Rect { x: t.dst_x as i32, y: t.dst_y as i32, w: g.width as i32, h: g.height as i32 };
            // Leave out the invisible shadow border some apps draw.
            if let [l, rt, tp, b] = self.prop32(w, self.a._GTK_FRAME_EXTENTS)[..] {
                let (l, rt, tp, b) = (l as i32, rt as i32, tp as i32, b as i32);
                r = Rect { x: r.x + l, y: r.y + tp, w: r.w - l - rt, h: r.h - tp - b };
            }
            covers.push(r);
        }
        const N: i32 = 20;
        (0..N).all(|i| (0..N).all(|j| {
            let (x, y) = (spot.x + spot.w * (2 * i + 1) / (2 * N), spot.y + spot.h * (2 * j + 1) / (2 * N));
            !self.screen.has(x, y) || covers.iter().any(|r| r.has(x, y))
        }))
    }

    fn event(&mut self, e: Event) -> Res<()> {
        let over = self.arrange.as_ref().map_or(x11rb::NONE, |a| a.win);
        if over != x11rb::NONE {
            match &e {
                Event::Expose(x) if x.window == over => return self.arrange_expose(x.x, x.y, x.width, x.height),
                Event::ButtonPress(x) if x.event == over => return self.arrange_press(x),
                Event::ButtonRelease(x) if x.event == over => return self.arrange_release(),
                Event::MotionNotify(x) if x.event == over => return self.arrange_motion(x),
                Event::KeyPress(x) if x.event == over => return self.key(*x),
                // Screen size changed: stop before redoing the layout.
                Event::ConfigureNotify(x) if x.window == self.root => self.end_arrange(true)?,
                _ => {}
            }
        }
        match e {
            // Left over from an arrange layer that has just closed.
            Event::ButtonPress(x) if x.event != self.panel => {}
            Event::MotionNotify(x) if x.event != self.panel => {}
            Event::KeyPress(x) if x.event != self.panel => {}
            Event::EnterNotify(x) if x.event != self.panel => {}
            Event::FocusOut(x) if x.event != self.panel => {}
            Event::Expose(e) if e.window == self.wall => {
                self.send(Rect { x: e.x as i32, y: e.y as i32, w: e.width as i32, h: e.height as i32 })?
            }
            Event::Expose(_) => self.panel_dirty = true,
            Event::EnterNotify(e) => {
                self.hover = true;
                self.pointer = (e.event_x as i32, e.event_y as i32);
            }
            Event::MotionNotify(e) => {
                self.hover = true;
                self.pointer = (e.event_x as i32, e.event_y as i32);
            }
            Event::LeaveNotify(e) if e.detail != NotifyDetail::INFERIOR && e.mode == NotifyMode::NORMAL => self.hover = false,
            Event::FocusOut(e) if matches!(e.mode, NotifyMode::NORMAL) && e.detail != NotifyDetail::POINTER => self.stop_editing(),
            Event::ButtonPress(e) => self.click(e)?,
            Event::KeyPress(e) => self.key(e)?,
            Event::SelectionNotify(e) => self.pasted(e)?,
            Event::MappingNotify(_) => self.load_keys()?,
            Event::ConfigureNotify(e) if e.window == self.root => {
                self.measure()?;
                self.rebuild()?;
            }
            Event::PropertyNotify(e) if e.atom == self.a._NET_WORKAREA => {
                let old = self.area;
                self.measure()?;
                if old != self.area {
                    self.rebuild()?;
                }
            }
            Event::PropertyNotify(e) if e.atom == self.a._NET_CLIENT_LIST_STACKING => self.restack()?,
            Event::ClientMessage(e) if e.data.as_data32()[0] == self.a.WM_DELETE_WINDOW => std::process::exit(0),
            Event::Error(_) => {} // windows can vanish while we look at them
            _ => {}
        }
        Ok(())
    }

    /// Slow housekeeping, about twice a second.
    fn tick(&mut self) -> Res<()> {
        // Our own changes go first, so reading the file cannot undo them.
        if self.save_at <= Instant::now() {
            self.save_now()?;
        }
        let seen = mtime();
        if self.arrange.is_none() && self.unsaved.is_empty() && seen != self.cfg_seen {
            self.cfg_seen = seen;
            match Config::load() {
                Ok(c) => self.use_config(c)?,
                Err(e) => {
                    eprintln!("settings: {e}");
                    self.cfg_error = Some(e);
                    self.panel_dirty = true;
                }
            }
        }
        if self.message.as_ref().is_some_and(|m| m.1 < Instant::now()) {
            self.message = None;
            self.panel_dirty = true;
        }
        if self.retry.is_some_and(|r| r.0 < Instant::now()) && self.loading.is_none() {
            let code = self.wanted.clone();
            let n = self.retry;
            self.fetch(code);
            self.retry = n.map(|r| (Instant::now() + Duration::from_secs(3600), r.1));
        }
        // At midnight, in daily mode.
        if self.cfg.daily && self.unsaved.is_empty() {
            self.choose();
        }
        // Catch a pointer that left without telling us.
        if self.hover {
            let p = self.c.query_pointer(self.root)?.reply()?;
            let r = self.panel_rect();
            self.hover = r.has(p.root_x as i32, p.root_y as i32);
        }
        self.restack()?;
        let was = self.paused;
        self.paused = self.hidden();
        if was != self.paused && std::env::var_os("PROTEIN_WALLPAPER_DEBUG").is_some() {
            eprintln!("{}", if self.paused { "paused" } else { "running" });
        }
        Ok(())
    }

    fn run_loop(&mut self) -> Res<()> {
        let mut last = Instant::now();
        let mut next_tick = Instant::now();
        loop {
            while let Some(e) = self.c.poll_for_event()? {
                self.event(e)?;
            }
            while let Ok((job, code, r)) = self.rx.try_recv() {
                if job == self.job {
                    self.loaded(code, r);
                }
            }
            let now = Instant::now();
            if now >= next_tick {
                self.tick()?;
                next_tick = now + Duration::from_millis(500);
            }
            let frame = Duration::from_secs_f32(1.0 / self.fps());
            let moving = self.moving();
            if moving && now - last >= frame {
                // After a pause, carry on from the same angle.
                let dt = (now - last).as_secs_f32().min(2.0 / self.fps());
                last = now;
                self.step(dt)?;
            }
            let arranging = self.arrange_step()?;
            if self.repaint && self.painted.elapsed() >= Duration::from_millis(25) {
                self.paint_frame(true)?;
            }
            let mut animating = false;
            if self.cfg.desktop.field {
                // Until the last word has settled, redraw at 60 frames a second.
                animating = self.animate_panel()?;
                if self.panel_dirty {
                    self.draw_panel()?;
                }
            }
            self.c.flush()?;
            let mut wait = next_tick.saturating_duration_since(Instant::now());
            if moving {
                wait = wait.min(frame.saturating_sub(last.elapsed()));
            }
            if self.repaint || arranging {
                wait = wait.min(Duration::from_millis(16));
            }
            if animating {
                wait = wait.min(Duration::from_millis(16));
            } else if self.menu > 0.0 && !self.hover && !self.editing {
                wait = wait.min(self.menu_until.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
            }
            if self.loading.is_some() {
                self.panel_dirty = true;
                wait = wait.min(Duration::from_millis(100));
            }
            let mut p = libc::pollfd { fd: self.c.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let ms = wait.as_micros().div_ceil(1000) as i32;
            if ms > 0 {
                unsafe { libc::poll(&mut p, 1, ms) };
            }
        }
    }
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n.saturating_sub(3)).collect::<String>().trim_end().to_string() + "..." }
}

fn wrap(s: &str, n: usize, max: usize) -> Vec<String> {
    let mut out: Vec<String> = vec![String::new()];
    for w in s.split_whitespace() {
        let cur = out.last_mut().unwrap();
        if !cur.is_empty() && cur.chars().count() + 1 + w.chars().count() > n {
            if out.len() == max {
                let last = out.last_mut().unwrap();
                *last = cut(&format!("{last}..."), n);
                return out;
            }
            out.push(cut(w, n));
        } else {
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(&cut(w, n));
        }
    }
    out
}

