//! The wallpaper itself: what is on screen, the menu, and what clicks do.
//! Two windows: the protein (under the desktop icons, ignores the mouse) and a
//! small panel with the code box (above them).

use crate::config::{Config, Tilt, AXES, MODES};
use crate::font::{Canvas, Face};
use crate::desk::{Desk, Ev, Key, Pointer, Rect, Res, Win};
use crate::{daily, fetch};
#[path = "arrange.rs"]
mod arrange;

use arrange::Arrange;
use protein_engine::{ascii::BLANK, Axis, Cell, GlyphSet, Model, Renderer, Rgb, View};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};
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
    desk: Desk,
    cfg: Config,
    cfg_seen: Option<SystemTime>,
    /// Set if the settings file has a mistake; shown until it is fixed.
    cfg_error: Option<String>,
    dpi: f32,

    screen: Rect,
    /// The free part of it, clear of bars and docks.
    area: Rect,
    /// The part of the monitor the protein may be drawn on. Its cells start at its corner.
    mon: Rect,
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
    panel_shape: Option<Rect>,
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
    arrange: Option<Arrange>,
    code_light: f32,
    panel_clock: Instant,
    cursor_now: Pointer,

    paused: bool,
}

pub fn run() -> Result<(), String> {
    start().map_err(|e| e.to_string())
}

fn start() -> Res<()> {
    let desk = Desk::open()?;
    crate::config::move_old_folders();
    let (cfg, cfg_error) = match Config::load() {
        Ok(c) => (c, None),
        Err(e) => (Config::default(), Some(e)),
    };
    let dpi = desk.scale();
    let face = Face::for_protein(&cfg.text, dpi)?;
    let small = Face::new(&cfg.text.font, 12.0 * dpi, 1.0, 1.15)?;
    let (tx, rx) = mpsc::channel();
    let view = cfg.engine_view(1, 1, (1.0, 1.0), (1.0, 1.0));
    let mut app = App {
        cfg_seen: mtime(), cfg_error, dpi,
        screen: Rect::default(), area: Rect::default(), mon: Rect::default(),
        glyphs: GlyphSet::new(b" ", b"", |_| [0.0; 6]),
        face, small,
        canvas: Canvas::new(1, 1, cfg.background()),
        shown: vec![], info: Overlay::default(), view, renderer: Renderer::default(),
        model: None, next: None, fade: 0.0, angle: 0.0, clock: 0.0, axis: cfg.axis(),
        tx, rx, job: 0, loading: None, loading_since: Instant::now(), wanted: String::new(), retry: None,
        hover: false, editing: false, typed: String::new(), message: None, panel_dirty: true, actions: vec![],
        panel_shape: None, pointer: (-1, -1), menu: 0.0, menu_until: Instant::now(),
        glow: [0.0; 10], word_x: vec![], held: None, page: Page::Main, sure: None,
        unsaved: vec![], save_at: Instant::now(), repaint: false, painted: Instant::now(),
        arrange: None, code_light: REST, panel_clock: Instant::now(), cursor_now: Pointer::Arrow,
        paused: false,
        cfg, desk,
    };
    app.measure()?;
    app.desk.match_bar(app.cfg.desktop.match_menu_bar, app.cfg.background());
    let panel = app.panel_rect();
    app.desk.make_windows(app.screen, panel, app.cfg.background(), app.cfg.desktop.field)?;
    app.shape_panel()?;
    app.rebuild(true)?;
    app.choose();
    app.run_loop()
}

fn mtime() -> Option<SystemTime> {
    std::fs::metadata(Config::path()).and_then(|m| m.modified()).ok()
}

impl App {
    /// Find the screen size and the usable part of the chosen monitor.
    fn measure(&mut self) -> Res<()> {
        (self.screen, self.mon, self.area) = self.desk.measure(&self.cfg.desktop.monitor)?;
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

    /// The panel only covers its text, so it never blocks more desktop than needed.
    fn shape_panel(&mut self) -> Res<()> {
        let r = self.panel_rect();
        let rect = if self.menu > 0.0 || self.editing {
            // Stays clickable until the menu has faded completely.
            Rect { x: 0, y: 0, w: r.w, h: r.h }
        } else {
            let n = self.field_text().chars().count().clamp(8, FIELD_CHARS) + 1;
            let w = (n * self.small.w) as i32;
            Rect { x: if self.at_right() { r.w - w } else { 0 }, y: self.code_y(), w, h: r.h - r.h / 2 }
        };
        if self.panel_shape != Some(rect) {
            self.panel_shape = Some(rect);
            self.desk.shape_panel(rect)?;
        }
        Ok(())
    }

    /// Redo everything that depends on settings or screen size.
    fn rebuild(&mut self, reset_panel: bool) -> Res<()> {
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
        let p = self.panel_rect();
        self.desk.layout(s, p, bg, self.cfg.desktop.field)?;
        // Fill the whole monitor, so nothing is cut off at a see-through dock.
        // The last cells may stick out past the screen, but not onto another monitor.
        let (m, a) = (self.mon, self.area);
        let count = |len: i32, cell: usize, last: bool| if last { (len as usize).div_ceil(cell) } else { len as usize / cell };
        let cols = count(m.w, self.face.w, m.x + m.w >= s.w).max(1);
        let rows = count(m.h, self.face.h, m.y + m.h >= s.h).max(1);
        self.view = self.cfg.engine_view(cols, rows, (self.face.w as f32, self.face.h as f32), (a.w as f32, a.h as f32));
        self.view.offset = ((a.x - m.x) as f32, (a.y - m.y) as f32);
        self.view.axis = self.axis;
        if reset_panel {
            self.word_x.clear();
            self.held = None;
        }
        self.shown = vec![BLANK; cols * rows];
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
        let offset = self.view.offset;
        self.view = self.cfg.engine_view(self.view.cols, self.view.rows, self.view.cell, self.view.area);
        self.view.offset = offset;
        self.view.axis = self.axis;
        self.repaint = true;
    }

    fn use_config(&mut self, c: Config) -> Res<()> {
        self.cfg_error = None;
        self.panel_dirty = true;
        if c != self.cfg {
            let bar = |c: &Config| (c.desktop.match_menu_bar, c.background());
            let (old, new) = (bar(&self.cfg), bar(&c));
            // Menu words are meant to slide when their values change. Keep
            // their positions unless the panel itself moves or changes font;
            // clearing them here made color and motion clicks flash.
            let reset_panel = self.cfg.text.font != c.text.font
                || self.cfg.desktop.monitor != c.desktop.monitor
                || self.cfg.desktop.field_corner != c.desktop.field_corner;
            self.cfg = c;
            if old != new {
                self.desk.match_bar(new.0, new.1);
            }
            self.measure()?;
            self.rebuild(reset_panel)?;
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
                let (x, y) = (self.mon.x as usize + col * fw, self.mon.y as usize + row * fh);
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
                    x: self.mon.x + (a * fw) as i32, y: self.mon.y + (row * fh) as i32,
                    w: ((b - a) * fw) as i32, h: fh as i32,
                })?;
                self.arrange_send(Rect {
                    x: self.mon.x + (a * fw) as i32, y: self.mon.y + (row * fh) as i32,
                    w: ((b - a) * fw) as i32, h: fh as i32,
                })?;
            }
        }
        Ok(())
    }

    fn send(&self, r: Rect) -> Res<()> {
        self.desk.put(Win::Wall, &self.canvas, r)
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
            let (x, y) = (self.mon.x as usize + i % self.view.cols * cw, self.mon.y as usize + i / self.view.cols * ch);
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
                    self.rebuild(false)?;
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
            (Some(_), _) => Pointer::Hand,
            (None, true) => Pointer::Text,
            _ => Pointer::Arrow,
        };
        if want != self.cursor_now {
            self.cursor_now = want;
            self.desk.cursor(want)?;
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
        let glass = self.desk.glass();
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
        self.desk.put(Win::Panel, &cv, Rect { x: 0, y: 0, w: r.w, h: r.h })
    }

    fn stop_editing(&mut self) {
        self.editing = false;
        self.typed.clear();
        self.panel_dirty = true;
    }

    fn click(&mut self, x: i32, y: i32, button: u8) -> Res<()> {
        self.hover = true;
        self.pointer = (x, y);
        let hit = self.hit(x, y);
        if let (4 | 5, Some((zone, act))) = (button, hit) {
            self.held = Some((x, y, zone, act));
            return self.nudge(act, if button == 4 { 1.0 } else { -1.0 });
        }
        if button != 1 {
            return Ok(());
        }
        if self.on_code_line(y) {
            self.editing = true;
            self.typed.clear();
            self.message = None;
            self.panel_dirty = true;
            self.desk.focus(Win::Panel)?;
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

    fn key(&mut self, key: Key) -> Res<()> {
        if self.arrange.is_some() {
            return self.arrange_key(key);
        }
        if !self.editing {
            return Ok(());
        }
        self.panel_dirty = true;
        match key {
            Key::Paste => self.desk.paste()?,
            Key::Enter => {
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
            Key::Esc => self.stop_editing(),
            Key::Back => {
                self.typed.pop();
            }
            Key::Char(c) => {
                if (' '..='~').contains(&c) && self.typed.len() < 20 {
                    self.typed.push(c);
                }
            }
        }
        Ok(())
    }

    fn pasted(&mut self, t: &str) {
        if self.editing {
            self.typed.extend(t.trim().chars().filter(|c| c.is_ascii_graphic()).take(20));
            self.typed.truncate(20);
            self.panel_dirty = true;
        }
    }

    // ---- getting along with the desktop ----

    /// Is the protein hidden (screen off, or windows on top of it)?
    fn hidden(&mut self) -> bool {
        if self.model.is_none() || !self.cfg.desktop.pause_when_covered || self.arrange.is_some() {
            return false;
        }
        let (c0, r0, c1, r1) = self.renderer.bounds;
        let (fw, fh) = (self.face.w as i32, self.face.h as i32);
        let spot = Rect {
            x: self.mon.x + c0 as i32 * fw, y: self.mon.y + r0 as i32 * fh,
            w: (c1.saturating_sub(c0)) as i32 * fw, h: (r1.saturating_sub(r0)) as i32 * fh,
        };
        // No window covers the part behind bars and docks.
        let spot = spot.intersect(self.area);
        if spot.w <= 0 || spot.h <= 0 {
            return false;
        }
        let Some(covers) = self.desk.covers() else { return true };
        const N: i32 = 20;
        (0..N).all(|i| (0..N).all(|j| {
            let (x, y) = (spot.x + spot.w * (2 * i + 1) / (2 * N), spot.y + spot.h * (2 * j + 1) / (2 * N));
            !self.screen.has(x, y) || covers.iter().any(|r| r.has(x, y))
        }))
    }

    fn event(&mut self, e: Ev) -> Res<()> {
        if self.arrange.is_some() {
            match &e {
                Ev::Expose(Win::Over, r) => return self.arrange_expose(*r),
                Ev::Press { win: Win::Over, x, y, button, shift } => return self.arrange_press(*x, *y, *button, *shift),
                Ev::Release(Win::Over) => return self.arrange_release(),
                Ev::Move(Win::Over, x, y) => return self.arrange_motion(*x, *y),
                Ev::Key(Win::Over, k) => return self.key(*k),
                // Screen size changed: stop before redoing the layout.
                Ev::Screen => self.end_arrange(true)?,
                _ => {}
            }
        }
        match e {
            Ev::Expose(Win::Wall, r) => self.send(r)?,
            Ev::Expose(Win::Panel, _) => self.panel_dirty = true,
            Ev::Move(Win::Panel, x, y) => {
                self.hover = true;
                self.pointer = (x, y);
            }
            Ev::Leave => self.hover = false,
            Ev::Blur => self.stop_editing(),
            Ev::Press { win: Win::Panel, x, y, button, .. } => self.click(x, y, button)?,
            Ev::Key(Win::Panel, k) => self.key(k)?,
            Ev::Pasted(t) => self.pasted(&t),
            Ev::Screen => {
                self.measure()?;
                self.rebuild(true)?;
            }
            Ev::Area => {
                let old = (self.screen, self.mon, self.area);
                self.measure()?;
                if old != (self.screen, self.mon, self.area) {
                    self.rebuild(true)?;
                }
            }
            // Left over from an arrange layer that has just closed.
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
            let (x, y) = self.desk.pointer()?;
            self.hover = self.panel_rect().has(x, y);
        }
        self.desk.restack()?;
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
            while let Some(e) = self.desk.poll()? {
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
            self.desk.flush()?;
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
            self.desk.wait(wait)?;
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

