//! Arrange mode: a layer over the desktop for moving and turning the protein.
//! It takes every click while open, so desktop icons cannot be moved by accident.

use super::*;
use protein_engine::math::M3;

/// Closes by itself after this long without input.
const IDLE: Duration = Duration::from_secs(20);
/// How much the desktop behind is dimmed, 0 to 1.
const DIM: f32 = 0.62;
const HINT: &str = "drag to turn   right-drag to move   scroll to zoom";
/// Degrees turned for each pixel dragged.
const TURN: f32 = 0.35;

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Move,
    Turn,
    Box,
}

pub(super) struct Arrange {
    pub(super) win: Window,
    gc: Gcontext,
    cv: Canvas,
    bg: Rgb,
    ink: Rgb,
    glass: bool,
    /// To go back to on cancel.
    old_view: crate::config::View,
    old_corner: String,
    old_angle: f32,
    old_clock: f32,
    drag: Option<Drag>,
    last: (i32, i32),
    /// Unsnapped position while dragging.
    raw: (f32, f32),
    moved: bool,
    turned: bool,
    sized: bool,
    /// Snap lines being shown, in screen pixels.
    lines: (Option<i32>, Option<i32>),
    hint: Rect,
    /// The hint line and the code, over everything else.
    texts: [Overlay; 2],
    /// Orientation during a turn.
    turn: Option<M3>,
    done: Rect,
    cancel: Rect,
    glow: [f32; 2],
    pointer: (i32, i32),
    input: Instant,
    clock: Instant,
    /// Visibility, 0 to 1, and whether it is on the way out.
    show: f32,
    closing: bool,
    focused: bool,
    redraw: bool,
}

impl Arrange {
    /// Colour of the layer itself at this pixel: dimmed, or a snap line.
    fn base(&self, x: i32, y: i32) -> [u8; 4] {
        let line = self.lines.0 == Some(x) || self.lines.1 == Some(y);
        if !self.glass {
            let c = if line { self.bg.mix(self.ink, 0.3) } else { self.bg };
            return [c.2, c.1, c.0, 255];
        }
        let m = |b: u8, i: u8| {
            let v = b as f32 * DIM;
            (if line { v + (i as f32 - v) * 0.3 } else { v }).round() as u8
        };
        let a = if line { DIM + (1.0 - DIM) * 0.3 } else { DIM };
        [m(self.bg.2, self.ink.2), m(self.bg.1, self.ink.1), m(self.bg.0, self.ink.0), (a * 255.0).round() as u8]
    }

    /// Draw a character over the plain layer, only inside `clip`.
    fn glyph(&mut self, face: &mut Face, x: i32, y: i32, c: char, ink: Rgb, clip: Rect) {
        let w = face.w;
        let cell = Rect { x, y, w: face.w as i32, h: face.h as i32 };
        let g = face.glyph(c);
        let r = cell.intersect(clip).intersect(Rect { x: 0, y: 0, w: self.cv.w as i32, h: self.cv.h as i32 });
        for py in r.y..r.y + r.h {
            for px in r.x..r.x + r.w {
                let a = g[(py - y) as usize * w + (px - x) as usize] as u32;
                let b = self.base(px, py);
                let m = |f: u8, b: u8| ((f as u32 * a + b as u32 * (255 - a) + 127) / 255) as u8;
                let i = (py as usize * self.cv.w + px as usize) * 4;
                self.cv.px[i..i + 4].copy_from_slice(&[m(ink.2, b[0]), m(ink.1, b[1]), m(ink.0, b[2]), m(255, b[3])]);
            }
        }
    }

    fn blend(&mut self, clip: Rect) {
        for t in &self.texts {
            t.blend(&mut self.cv, clip);
        }
    }

    /// Keep the copy of the protein on this layer, so it is not dimmed.
    pub(super) fn cell(&mut self, face: &mut Face, x: usize, y: usize, cell: Cell) {
        let r = Rect { x: x as i32, y: y as i32, w: face.w as i32, h: face.h as i32 };
        self.glyph(face, r.x, r.y, cell.ch as char, cell.rgb, r);
        self.blend(r);
    }
}

impl App {
    pub(super) fn start_arrange(&mut self) -> Res<()> {
        if self.arrange.is_some() || self.model.is_none() {
            return Ok(());
        }
        self.save_now()?;
        self.stop_editing();
        self.hover = false;
        self.menu_until = Instant::now();
        let bg = self.cfg.background();
        let win = self.c.generate_id()?;
        let pixel = (bg.0 as u32) << 16 | (bg.1 as u32) << 8 | bg.2 as u32;
        let glass = self.panel_depth == 32;
        let aux = CreateWindowAux::new()
            .background_pixel(if glass { 0 } else { pixel })
            .event_mask(
                EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION
                    | EventMask::KEY_PRESS,
            )
            .cursor(self.cursors[0]);
        self.new_window(win, self.screen, true, &aux, "Protein wallpaper arrange")?;
        let gc = self.c.generate_id()?;
        self.c.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0))?;
        self.c.change_property32(PropMode::REPLACE, win, self.a._NET_WM_WINDOW_OPACITY, AtomEnum::CARDINAL, &[0])?;
        let (view, now) = (self.cfg.view.clone(), Instant::now());
        self.arrange = Some(Arrange {
            win, gc, bg, glass,
            ink: self.cfg.ink(),
            cv: Canvas::new(self.screen.w as usize, self.screen.h as usize, bg),
            raw: (view.x, view.y),
            old_view: view,
            old_corner: self.cfg.desktop.field_corner.clone(),
            old_angle: self.angle, old_clock: self.clock,
            drag: None, last: (0, 0), moved: false, turned: false, sized: false, lines: (None, None),
            hint: Rect::default(), texts: Default::default(), turn: None, done: Rect::default(), cancel: Rect::default(), glow: [0.0; 2], pointer: (-1, -1),
            input: now, clock: now, show: 0.0, closing: false, focused: false, redraw: true,
        });
        self.arrange_paint()?;
        self.c.map_window(win)?;
        Ok(())
    }

    pub(super) fn arrange_redraw(&mut self) {
        if let Some(a) = &mut self.arrange {
            (a.bg, a.ink) = (self.cfg.background(), self.cfg.ink());
            a.redraw = true;
        }
    }

    /// Where the code rests on screen; a little larger so it is easy to grab.
    fn code_spot(&self) -> Rect {
        let p = self.panel_rect();
        let w = ((self.field_text().chars().count().max(8) + 2) * self.small.w) as i32;
        Rect { x: if self.at_right() { p.x + p.w - w } else { p.x }, y: p.y + self.code_y(), w, h: p.h - p.h / 2 }
    }

    /// Draw the whole layer again.
    fn arrange_paint(&mut self) -> Res<()> {
        let Some(mut a) = self.arrange.take() else { return Ok(()) };
        a.redraw = false;
        let plain = {
            let keep = a.lines;
            a.lines = (None, None);
            let p = a.base(0, 0);
            a.lines = keep;
            p
        };
        for p in a.cv.px.chunks_exact_mut(4) {
            p.copy_from_slice(&plain);
        }
        let (w, h) = (a.cv.w as i32, a.cv.h as i32);
        if let Some(x) = a.lines.0.filter(|x| (0..w).contains(x)) {
            for y in self.area.y..self.area.y + self.area.h {
                let c = a.base(x, y);
                let i = ((y * w + x) * 4) as usize;
                a.cv.px[i..i + 4].copy_from_slice(&c);
            }
        }
        if let Some(y) = a.lines.1.filter(|y| (0..h).contains(y)) {
            for x in self.area.x..self.area.x + self.area.w {
                let c = a.base(x, y);
                let i = ((y * w + x) * 4) as usize;
                a.cv.px[i..i + 4].copy_from_slice(&c);
            }
        }
        // Hint line, centred near the bottom.
        let (fw, fh) = (self.small.w as i32, self.small.h as i32);
        let line = format!("{HINT}   done   cancel");
        let wide = line.len() as i32 * fw;
        let (x, y) = (self.area.x + (self.area.w - wide) / 2, self.area.y + self.area.h - (64.0 * self.dpi) as i32);
        let pad = fw;
        a.hint = Rect { x: x - 2 * pad, y: y - fh / 2, w: wide + 4 * pad, h: 2 * fh };
        let at = HINT.len() as i32 + 3;
        a.done = Rect { x: x + at * fw - pad, y: y - fh / 2, w: 4 * fw + 2 * pad, h: 2 * fh };
        a.cancel = Rect { x: x + (at + 7) * fw - pad, y: y - fh / 2, w: 6 * fw + 2 * pad, h: 2 * fh };
        for (i, cell) in self.shown.iter().enumerate() {
            if cell.ch != b' ' {
                let (cx, cy) = (i % self.view.cols * self.face.w, i / self.view.cols * self.face.h);
                let (cx, cy) = (self.area.x + cx as i32, self.area.y + cy as i32);
                a.glyph(&mut self.face, cx, cy, cell.ch as char, cell.rgb, self.screen);
            }
        }
        // The code, bright, to show it can be dragged.
        a.texts = Default::default();
        if self.cfg.desktop.field {
            let (t, spot) = (self.field_text(), self.code_spot());
            let x = if self.at_right() { spot.x + spot.w - t.chars().count() as i32 * fw } else { spot.x };
            let w = t.chars().count() as i32 * fw;
            a.texts[1] = Overlay::new(Rect { x, y: spot.y, w, h: spot.h });
            a.texts[1].text(&mut self.small, x, spot.y + 2, &t, a.bg.mix(a.ink, 0.96));
            a.blend(self.screen);
        }
        self.arrange = Some(a);
        self.arrange_hint()?;
        self.arrange_send(self.screen)
    }

    fn arrange_hint(&mut self) -> Res<()> {
        let Some(mut a) = self.arrange.take() else { return Ok(()) };
        let (fw, fh) = (self.small.w as i32, self.small.h as i32);
        let (x, y) = (a.hint.x + 2 * fw, a.hint.y + fh / 2);
        let ink = |k: f32| a.bg.mix(a.ink, k);
        let (dim, d, c) = (ink(0.72), ink(0.84 + 0.16 * a.glow[0]), ink(0.72 + 0.28 * a.glow[1]));
        let r = a.hint;
        let mut t = Overlay::new(r);
        t.text(&mut self.small, x, y, HINT, dim);
        t.text(&mut self.small, a.done.x + fw, y, "done", d);
        t.text(&mut self.small, a.cancel.x + fw, y, "cancel", c);
        a.texts[0] = t;
        // Redraw what is behind the words, then the words.
        let all = r.intersect(Rect { x: 0, y: 0, w: a.cv.w as i32, h: a.cv.h as i32 });
        for py in all.y..all.y + all.h {
            for px in all.x..all.x + all.w {
                let b = a.base(px, py);
                let i = (py as usize * a.cv.w + px as usize) * 4;
                a.cv.px[i..i + 4].copy_from_slice(&b);
            }
        }
        for (i, cell) in self.shown.iter().enumerate().filter(|(_, c)| c.ch != b' ') {
            let (cx, cy) = (i % self.view.cols * self.face.w, i / self.view.cols * self.face.h);
            a.glyph(&mut self.face, self.area.x + cx as i32, self.area.y + cy as i32, cell.ch as char, cell.rgb, r);
        }
        a.blend(r);
        self.arrange = Some(a);
        self.arrange_send(r)
    }

    pub(super) fn arrange_send(&self, r: Rect) -> Res<()> {
        match &self.arrange {
            Some(a) => self.put(a.win, a.gc, self.panel_depth, &a.cv, r),
            None => Ok(()),
        }
    }

    pub(super) fn arrange_expose(&mut self, x: u16, y: u16, w: u16, h: u16) -> Res<()> {
        // First time on screen: ask for the keyboard, for Enter and Esc.
        if let Some(a) = &mut self.arrange {
            if !a.focused {
                a.focused = true;
                let win = a.win;
                self.c.set_input_focus(InputFocus::PARENT, win, x11rb::CURRENT_TIME)?;
            }
        }
        self.arrange_send(Rect { x: x as i32, y: y as i32, w: w as i32, h: h as i32 })
    }

    pub(super) fn arrange_key(&mut self, sym: u32) -> Res<()> {
        match sym {
            0xff0d | 0xff8d => self.end_arrange(true),
            0xff1b => self.end_arrange(false),
            _ => Ok(()),
        }
    }

    pub(super) fn arrange_press(&mut self, e: &ButtonPressEvent) -> Res<()> {
        let (x, y) = (e.event_x as i32, e.event_y as i32);
        let spot = self.code_spot();
        let Some(a) = &mut self.arrange else { return Ok(()) };
        if a.closing {
            return Ok(());
        }
        a.input = Instant::now();
        (a.pointer, a.last) = ((x, y), (x, y));
        let win = a.win;
        match e.detail {
            1 if a.done.has(x, y) => return self.end_arrange(true),
            1 if a.cancel.has(x, y) => return self.end_arrange(false),
            1 if self.cfg.desktop.field && spot.has(x, y) => a.drag = Some(Drag::Box),
            // Right-drag moves; so does Shift-drag, for touchpads.
            b @ (1 | 3) if b == 3 || u16::from(e.state) & 1 != 0 => {
                a.drag = Some(Drag::Move);
                a.raw = (self.cfg.view.x, self.cfg.view.y);
            }
            1 => {
                a.drag = Some(Drag::Turn);
                a.turn = None;
            }
            4 | 5 => {
                a.sized = true;
                let k = if e.detail == 4 { 1.04 } else { 1.0 / 1.04 };
                self.cfg.view.size = (self.cfg.view.size * k).clamp(0.2, 1.6);
                self.reframe();
            }
            _ => {}
        }
        self.c.set_input_focus(InputFocus::PARENT, win, e.time)?;
        Ok(())
    }

    pub(super) fn arrange_release(&mut self) -> Res<()> {
        if let Some(a) = &mut self.arrange {
            a.drag = None;
            a.input = Instant::now();
            if a.lines != (None, None) {
                a.lines = (None, None);
                a.redraw = true;
            }
        }
        Ok(())
    }

    pub(super) fn arrange_motion(&mut self, e: &MotionNotifyEvent) -> Res<()> {
        let (x, y) = (e.event_x as i32, e.event_y as i32);
        let area = self.area;
        // Tilt on screen now, in case it is set to automatic.
        let tilt = match self.cfg.view.pitch { Tilt::Deg(d) => d, _ => self.renderer.pitch().unwrap_or(14.0) };
        let Some(a) = &mut self.arrange else { return Ok(()) };
        if a.closing {
            return Ok(());
        }
        a.input = Instant::now();
        let (dx, dy) = ((x - a.last.0) as f32, (y - a.last.1) as f32);
        a.last = (x, y);
        a.pointer = (x, y);
        match a.drag {
            Some(Drag::Move) => {
                a.moved = true;
                a.raw.0 = (a.raw.0 + dx / area.w as f32).clamp(0.0, 1.0);
                a.raw.1 = (a.raw.1 + dy / area.h as f32).clamp(0.0, 1.0);
                let snap = |v: f32, full: i32| {
                    let near = [1.0 / 3.0, 0.5, 2.0 / 3.0].into_iter().find(|t| (v - t).abs() * (full as f32) < 14.0);
                    (near.unwrap_or(v), near.map(|t| (t * full as f32) as i32))
                };
                let ((vx, lx), (vy, ly)) = (snap(a.raw.0, area.w), snap(a.raw.1, area.h));
                let lines = (lx.map(|l| area.x + l), ly.map(|l| area.y + l));
                a.redraw |= lines != a.lines;
                a.lines = lines;
                (self.cfg.view.x, self.cfg.view.y) = (vx, vy);
                self.reframe();
            }
            Some(Drag::Turn) => {
                if !a.turned {
                    // From here on, the turn you see is the turn that is kept.
                    a.turned = true;
                    a.turn = Some(self.view.orientation(tilt.to_radians(), self.angle));
                    (self.angle, self.clock) = (0.0, 0.0);
                }
                // Always about the screen's own axes, whichever way it faces.
                let v = &mut self.cfg.view;
                let was = a.turn.unwrap_or_else(|| M3::from_turn(v.roll.to_radians(), tilt.to_radians(), v.yaw.to_radians()));
                let by = |d: f32| (d * TURN).to_radians();
                let now = M3::rot_y(by(dx)).mul(&M3::rot_x(by(dy))).mul(&was).squared_up();
                a.turn = Some(now);
                let (roll, pitch, yaw) = now.to_turn();
                (v.roll, v.yaw) = (roll.to_degrees(), yaw.to_degrees());
                v.pitch = Tilt::Deg(pitch.to_degrees());
                self.reframe();
            }
            Some(Drag::Box) => {
                let top = if y < area.y + area.h / 2 { "top" } else { "bottom" };
                let side = if x < area.x + area.w / 2 { "left" } else { "right" };
                let corner = format!("{top}-{side}");
                if corner != self.cfg.desktop.field_corner {
                    self.set_corner(corner)?;
                }
            }
            None => {}
        }
        Ok(())
    }

    fn set_corner(&mut self, corner: String) -> Res<()> {
        self.cfg.desktop.field_corner = corner;
        self.panel_shape = None;
        // The protein's name may have to make room, so lay everything out again.
        self.rebuild()
    }

    /// Close, keeping or undoing the changes. It fades out, but lets clicks
    /// through to the desktop straight away.
    pub(super) fn end_arrange(&mut self, keep: bool) -> Res<()> {
        let Some(a) = &mut self.arrange else { return Ok(()) };
        if a.closing {
            return Ok(());
        }
        a.closing = true;
        a.drag = None;
        a.lines = (None, None);
        a.redraw = true;
        let (win, moved, turned, sized) = (a.win, a.moved, a.turned, a.sized);
        self.c.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, &[])?;
        if keep {
            // Round to what the file will hold, so saving causes no jump.
            let to = |v: f32, n: f32| (v * n).round() / n;
            let w = &mut self.cfg.view;
            (w.x, w.y, w.size) = (to(w.x, 1e4), to(w.y, 1e4), to(w.size, 1e3));
            (w.yaw, w.roll) = (to(w.yaw, 10.0), to(w.roll, 10.0));
            if let Tilt::Deg(d) = &mut w.pitch {
                *d = to(*d, 10.0);
            }
            let v = self.cfg.view.clone();
            let corner = self.cfg.desktop.field_corner.clone();
            if moved {
                self.later("view.x", format!("{:.4}", v.x));
                self.later("view.y", format!("{:.4}", v.y));
            }
            if sized {
                self.later("view.size", format!("{:.3}", v.size));
            }
            if turned {
                self.later("view.yaw", format!("{:.1}", v.yaw));
                self.later("view.roll", format!("{:.1}", v.roll));
                if let Tilt::Deg(d) = v.pitch {
                    self.later("view.pitch", format!("{d:.1}"));
                }
            }
            if self.arrange.as_ref().is_some_and(|a| a.old_corner != corner) {
                self.later("desktop.field_corner", corner);
            }
            // Written shortly, after the fade, so nothing stutters.
        } else if let Some(a) = &self.arrange {
            let (view, corner) = (a.old_view.clone(), a.old_corner.clone());
            (self.angle, self.clock) = (a.old_angle, a.old_clock);
            self.cfg.view = view;
            if corner != self.cfg.desktop.field_corner {
                self.set_corner(corner)?;
            }
            self.reframe();
        }
        Ok(())
    }

    /// Fades, the idle timer and redraws. Returns true while something changes.
    pub(super) fn arrange_step(&mut self) -> Res<bool> {
        let Some(a) = &mut self.arrange else { return Ok(false) };
        let now = Instant::now();
        let dt = now.duration_since(a.clock).as_secs_f32().min(0.04);
        a.clock = now;
        if !a.closing && now.duration_since(a.input) > IDLE {
            self.end_arrange(true)?;
        }
        let Some(a) = &mut self.arrange else { return Ok(false) };
        let was = a.show;
        a.show = (a.show + if a.closing { -dt / 0.28 } else { dt / 0.28 }).clamp(0.0, 1.0);
        let win = a.win;
        if a.closing && a.show == 0.0 {
            let gc = a.gc;
            self.arrange = None;
            self.c.free_gc(gc)?;
            self.c.destroy_window(win)?;
            return Ok(false);
        }
        let fading = was != a.show;
        if fading {
            let o = (ease(a.show) as f64 * u32::MAX as f64) as u32;
            self.c.change_property32(PropMode::REPLACE, win, self.a._NET_WM_WINDOW_OPACITY, AtomEnum::CARDINAL, &[o])?;
        }
        let Some(a) = &mut self.arrange else { return Ok(false) };
        let before = a.glow;
        let over = [a.done.has(a.pointer.0, a.pointer.1), a.cancel.has(a.pointer.0, a.pointer.1)];
        for (g, o) in a.glow.iter_mut().zip(over) {
            glide(g, (o && a.drag.is_none()) as u8 as f32, dt);
        }
        let (glowing, redraw) = (before != a.glow, a.redraw);
        if redraw {
            self.arrange_paint()?;
        } else if glowing {
            self.arrange_hint()?;
        }
        Ok(fading || glowing || redraw)
    }
}
