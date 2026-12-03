//! Linux with X11.

use super::{Ev, Key, Pointer, Rect, Res, Win, NOT_RUNNING, RUNNING};
use crate::font::Canvas;
use protein_engine::Rgb;
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::dpms::ConnectionExt as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_DESKTOP, _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_STATE, _NET_WM_STATE_STICKY, _NET_WM_STATE_SKIP_TASKBAR, _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_STATE_BELOW, _NET_WM_STATE_HIDDEN, _NET_WM_WINDOW_OPACITY, _NET_WM_DESKTOP, _NET_CURRENT_DESKTOP, _NET_WORKAREA,
        _NET_CLIENT_LIST_STACKING, _NET_ACTIVE_WINDOW, _NET_RESTACK_WINDOW, _NET_SHOWING_DESKTOP, _NET_WM_NAME, _NET_WM_PID,
        _GTK_FRAME_EXTENTS, UTF8_STRING, CLIPBOARD, WM_PROTOCOLS, WM_DELETE_WINDOW, WM_TAKE_FOCUS, PROTEIN_PASTE,
    }
}

pub struct Desk {
    c: RustConnection,
    a: Atoms,
    root: Window,
    depth: u8,
    lock: Atom,
    wall: Window,
    panel: Window,
    over: Window,
    gc: Gcontext,
    /// See-through panel (needs a compositor, as GNOME has).
    panel_depth: u8,
    panel_gc: Gcontext,
    over_gc: Gcontext,
    panel_visual: Visualid,
    panel_cmap: Colormap,
    cursors: [Cursor; 3],
    keys: Vec<u32>,
    keys_per: usize,
    min_key: u8,
    /// When the last key or click happened, which taking the keyboard needs.
    time: Timestamp,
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
        false => Err(NOT_RUNNING.into()),
    }
}


impl Desk {
    pub fn open() -> Res<Desk> {
        let (c, num) = x11rb::connect(None).map_err(|e| format!("No X11 display to draw on: {e}"))?;
        let screen = c.setup().roots[num].clone();
        let a = Atoms::new(&c)?.reply()?;
        // One copy at a time.
        let lock = c.intern_atom(false, b"_PROTEIN_WALLPAPER")?.reply()?.atom;
        if c.get_selection_owner(lock)?.reply()?.owner != x11rb::NONE {
            return Err(RUNNING.into());
        }
        let gc = c.generate_id()?;
        c.create_gc(gc, screen.root, &CreateGCAux::new().graphics_exposures(0))?;
        let (wall, panel) = (c.generate_id()?, c.generate_id()?);
        c.change_window_attributes(
            screen.root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
        )?;
        let mut d = Desk {
            root: screen.root, depth: screen.root_depth, a, lock, wall, panel, over: x11rb::NONE, gc,
            panel_depth: 0, panel_gc: gc, over_gc: gc, panel_visual: 0, panel_cmap: 0, cursors: [0; 3],
            keys: vec![], keys_per: 1, min_key: 8, time: x11rb::CURRENT_TIME,
            last_stack: Instant::now(), wm_types: HashMap::new(), c,
        };
        d.load_keys()?;
        Ok(d)
    }

    /// Text size multiplier from the desktop's DPI setting.
    pub fn scale(&self) -> f32 {
        ui_scale(&self.c, self.root)
    }

    /// Can windows be see-through?
    pub fn glass(&self) -> bool {
        self.panel_depth == 32
    }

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
    pub fn measure(&self, want: &str) -> Res<(Rect, Rect, Rect)> {
        let g = self.c.get_geometry(self.root)?.reply()?;
        let screen = Rect { x: 0, y: 0, w: g.width as i32, h: g.height as i32 };
        let mut mon = screen;
        if let Ok(list) = self.c.randr_get_monitors(self.root, true).map_err(drop).and_then(|r| r.reply().map_err(drop)) {
            let named = list.monitors.iter().find(|m| {
                self.c.get_atom_name(m.name).ok().and_then(|r| r.reply().ok()).is_some_and(|n| n.name == want.as_bytes())
            });
            if let Some(m) = named.or(list.monitors.iter().find(|m| m.primary)).or(list.monitors.first()) {
                mon = Rect { x: m.x as i32, y: m.y as i32, w: m.width as i32, h: m.height as i32 };
            }
        }
        // Stay clear of the top bar and the dock.
        let wa = self.prop32(self.root, self.a._NET_WORKAREA);
        let mut area = mon;
        let desk = self.prop32(self.root, self.a._NET_CURRENT_DESKTOP).first().copied().unwrap_or(0) as usize * 4;
        if let Some(v) = wa.get(desk..desk + 4).or(wa.get(..4)) {
            let r = mon.intersect(Rect { x: v[0] as i32, y: v[1] as i32, w: v[2] as i32, h: v[3] as i32 });
            if r.w > mon.w / 2 && r.h > mon.h / 2 {
                area = r;
            }
        }
        Ok((screen, mon, area))
    }

    /// Only macOS colors its bar from the desktop picture.
    pub fn match_bar(&self, _on: bool, _bg: Rgb) {}

    pub fn make_windows(&mut self, whole: Rect, p: Rect, bg: Rgb, field: bool) -> Res<()> {
        let pixel = (bg.0 as u32) << 16 | (bg.1 as u32) << 8 | bg.2 as u32;
        let visual = self.c.setup().roots.iter().find(|s| s.root == self.root).map_or(0, |s| s.root_visual);
        // Arrow, text caret, hand.
        self.cursors = [self.make_cursor(68)?, self.make_cursor(152)?, self.make_cursor(60)?];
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
        self.new_window(self.wall, whole, false, &wall, "Protein wallpaper")?;
        let back = if self.panel_depth == 32 { 0 } else { pixel };
        let aux = CreateWindowAux::new().background_pixel(back).event_mask(keys).cursor(self.cursors[0]);
        self.new_window(self.panel, p, true, &aux, "Protein wallpaper code box")?;
        self.panel_gc = self.c.generate_id()?;
        self.c.create_gc(self.panel_gc, self.panel, &CreateGCAux::new().graphics_exposures(0))?;
        // Clicks on the wallpaper go to whatever is behind it.
        self.c.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, self.wall, 0, 0, &[])?;
        self.c.map_window(self.wall)?;
        self.c.configure_window(self.wall, &ConfigureWindowAux::new().stack_mode(StackMode::BELOW))?;
        if field {
            self.c.map_window(self.panel)?;
        }
        // Holding this says a copy is running.
        self.c.set_selection_owner(self.wall, self.lock, x11rb::CURRENT_TIME)?;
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

    fn make_cursor(&self, glyph: u16) -> Res<Cursor> {
        let (f, cur) = (self.c.generate_id()?, self.c.generate_id()?);
        self.c.open_font(f, b"cursor")?;
        self.c.create_glyph_cursor(cur, f, f, glyph, glyph + 1, 0xffff, 0xffff, 0xffff, 0, 0, 0)?;
        self.c.close_font(f)?;
        Ok(cur)
    }

    /// The panel takes clicks only in this part of it.
    pub fn shape_panel(&self, r: Rect) -> Res<()> {
        let rect = Rectangle { x: r.x as i16, y: r.y as i16, width: r.w as u16, height: r.h as u16 };
        for k in [shape::SK::BOUNDING, shape::SK::INPUT] {
            self.c.shape_rectangles(shape::SO::SET, k, ClipOrdering::UNSORTED, self.panel, 0, 0, &[rect])?;
        }
        Ok(())
    }

    pub fn layout(&self, screen: Rect, panel: Rect, bg: Rgb, field: bool) -> Res<()> {
        let pixel = (bg.0 as u32) << 16 | (bg.1 as u32) << 8 | bg.2 as u32;
        for w in [self.wall, self.panel] {
            let pixel = if w == self.panel && self.glass() { 0 } else { pixel };
            self.c.change_window_attributes(w, &ChangeWindowAttributesAux::new().background_pixel(pixel))?;
        }
        let at = |r: Rect| ConfigureWindowAux::new().x(r.x).y(r.y).width(r.w as u32).height(r.h as u32);
        self.c.configure_window(self.wall, &at(screen))?;
        self.c.configure_window(self.panel, &at(panel))?;
        if field {
            self.c.map_window(self.panel)?;
        } else {
            self.c.unmap_window(self.panel)?;
        }
        Ok(())
    }

    fn id(&self, w: Win) -> Window {
        match w {
            Win::Wall => self.wall,
            Win::Panel => self.panel,
            Win::Over => self.over,
        }
    }

    /// Show this part of a picture on a window.
    pub fn put(&self, win: Win, cv: &Canvas, r: Rect) -> Res<()> {
        let r = r.on(cv);
        if r.w <= 0 || r.h <= 0 {
            return Ok(());
        }
        let (gc, depth) = match win {
            Win::Wall => (self.gc, self.depth),
            Win::Panel => (self.panel_gc, self.panel_depth),
            Win::Over => (self.over_gc, self.panel_depth),
        };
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
            self.c.put_image(
                ImageFormat::Z_PIXMAP, self.id(win), gc, r.w as u16, n as u16, r.x as i16, y as i16, 0, depth, &data,
            )?;
            y += n;
        }
        Ok(())
    }

    /// Make the arrange layer, not yet visible.
    pub fn open_over(&mut self, screen: Rect, bg: Rgb) -> Res<()> {
        self.over = self.c.generate_id()?;
        let pixel = (bg.0 as u32) << 16 | (bg.1 as u32) << 8 | bg.2 as u32;
        let aux = CreateWindowAux::new()
            .background_pixel(if self.glass() { 0 } else { pixel })
            .event_mask(
                EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION
                    | EventMask::KEY_PRESS,
            )
            .cursor(self.cursors[0]);
        self.new_window(self.over, screen, true, &aux, "Protein wallpaper arrange")?;
        self.over_gc = self.c.generate_id()?;
        self.c.create_gc(self.over_gc, self.over, &CreateGCAux::new().graphics_exposures(0))?;
        self.over_opacity(0.0)
    }
    pub fn show_over(&self) -> Res<()> {
        self.c.map_window(self.over)?;
        Ok(())
    }
    pub fn over_opacity(&self, k: f32) -> Res<()> {
        let o = (k as f64 * u32::MAX as f64) as u32;
        self.c.change_property32(PropMode::REPLACE, self.over, self.a._NET_WM_WINDOW_OPACITY, AtomEnum::CARDINAL, &[o])?;
        Ok(())
    }
    /// From now on clicks go to what is behind the arrange layer.
    pub fn let_clicks_through(&self) -> Res<()> {
        self.c.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, self.over, 0, 0, &[])?;
        Ok(())
    }
    pub fn close_over(&mut self) -> Res<()> {
        self.c.free_gc(self.over_gc)?;
        self.c.destroy_window(self.over)?;
        self.over = x11rb::NONE;
        Ok(())
    }

    /// Give this window the keyboard.
    pub fn focus(&self, w: Win) -> Res<()> {
        self.c.set_input_focus(InputFocus::PARENT, self.id(w), self.time)?;
        Ok(())
    }
    pub fn cursor(&self, p: Pointer) -> Res<()> {
        let cur = self.cursors[p as usize];
        self.c.change_window_attributes(self.panel, &ChangeWindowAttributesAux::new().cursor(cur))?;
        Ok(())
    }
    /// Ask for the clipboard; it arrives later as `Ev::Pasted`.
    pub fn paste(&self) -> Res<()> {
        self.c.convert_selection(self.panel, self.a.CLIPBOARD, self.a.UTF8_STRING, self.a.PROTEIN_PASTE, self.time)?;
        Ok(())
    }
    pub fn pointer(&self) -> Res<(i32, i32)> {
        let p = self.c.query_pointer(self.root)?.reply()?;
        Ok((p.root_x as i32, p.root_y as i32))
    }
    pub fn flush(&self) -> Res<()> {
        self.c.flush()?;
        Ok(())
    }
    /// Sleep until something happens, or this long.
    pub fn wait(&self, time: Duration) -> Res<()> {
        let mut p = libc::pollfd { fd: self.c.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ms = time.as_micros().div_ceil(1000) as i32;
        if ms > 0 {
            unsafe { libc::poll(&mut p, 1, ms) };
        }
        Ok(())
    }

    pub fn poll(&mut self) -> Res<Option<Ev>> {
        while let Some(e) = self.c.poll_for_event()? {
            if let Some(e) = self.translate(e)? {
                return Ok(Some(e));
            }
        }
        Ok(None)
    }

    fn win(&self, w: Window) -> Option<Win> {
        match w {
            x11rb::NONE => None,
            w if w == self.wall => Some(Win::Wall),
            w if w == self.panel => Some(Win::Panel),
            w if w == self.over => Some(Win::Over),
            _ => None,
        }
    }

    fn translate(&mut self, e: Event) -> Res<Option<Ev>> {
        let panel = self.panel;
        Ok(match e {
            Event::Expose(e) => self.win(e.window).map(|w| {
                Ev::Expose(w, Rect { x: e.x as i32, y: e.y as i32, w: e.width as i32, h: e.height as i32 })
            }),
            Event::EnterNotify(e) if e.event == panel => Some(Ev::Move(Win::Panel, e.event_x as i32, e.event_y as i32)),
            Event::MotionNotify(e) => self.win(e.event).map(|w| Ev::Move(w, e.event_x as i32, e.event_y as i32)),
            Event::LeaveNotify(e) if e.event == panel && e.detail != NotifyDetail::INFERIOR && e.mode == NotifyMode::NORMAL => {
                Some(Ev::Leave)
            }
            Event::FocusOut(e) if e.event == panel && e.mode == NotifyMode::NORMAL && e.detail != NotifyDetail::POINTER => {
                Some(Ev::Blur)
            }
            Event::ButtonPress(e) => {
                self.time = e.time;
                let shift = u16::from(e.state) & 1 != 0;
                let (x, y, button) = (e.event_x as i32, e.event_y as i32, e.detail);
                self.win(e.event).map(|win| Ev::Press { win, x, y, button, shift })
            }
            Event::ButtonRelease(e) => self.win(e.event).map(Ev::Release),
            Event::KeyPress(e) => {
                self.time = e.time;
                self.win(e.event).and_then(|w| Some(Ev::Key(w, self.key(&e)?)))
            }
            Event::SelectionNotify(e) if e.property != x11rb::NONE => {
                let r = self.c.get_property(true, panel, e.property, AtomEnum::ANY, 0, 64)?.reply()?;
                Some(Ev::Pasted(String::from_utf8_lossy(&r.value).into_owned()))
            }
            Event::MappingNotify(_) => {
                self.load_keys()?;
                None
            }
            Event::ConfigureNotify(e) if e.window == self.root => Some(Ev::Screen),
            Event::PropertyNotify(e) if e.atom == self.a._NET_WORKAREA => Some(Ev::Area),
            Event::PropertyNotify(e) if e.atom == self.a._NET_CLIENT_LIST_STACKING => {
                self.restack()?;
                None
            }
            Event::ClientMessage(e) if e.data.as_data32()[0] == self.a.WM_DELETE_WINDOW => std::process::exit(0),
            _ => None, // including errors: windows can vanish while we look at them
        })
    }

    fn key(&self, e: &KeyPressEvent) -> Option<Key> {
        let state = u16::from(e.state);
        let i = (e.detail - self.min_key) as usize * self.keys_per;
        let sym = |k: usize| self.keys.get(i + k).copied().unwrap_or(0);
        let sym = if state & 1 != 0 && sym(1) != 0 { sym(1) } else { sym(0) };
        Some(match sym {
            0xff0d | 0xff8d => Key::Enter,
            0xff1b => Key::Esc,
            _ if state & 4 != 0 => return matches!(sym, 0x76 | 0x56).then_some(Key::Paste),
            0xff08 => Key::Back,
            // Number pad digits.
            0xffb0..=0xffb9 => Key::Char((b'0' + (sym - 0xffb0) as u8) as char),
            0x20..=0x7e => Key::Char(sym as u8 as char),
            _ => return None,
        })
    }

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
    pub fn restack(&mut self) -> Res<()> {
        let list = self.prop32(self.root, self.a._NET_CLIENT_LIST_STACKING);
        let spot = |w: Window| list.iter().position(|&x| x == w);
        let (Some(wp), pp) = (spot(self.wall), spot(self.panel)) else { return Ok(()) };
        if self.last_stack.elapsed() < Duration::from_millis(200) {
            return Ok(());
        }
        self.last_stack = Instant::now();
        let over = self.over;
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

    /// Windows that may cover the protein. None if the screen is off.
    pub fn covers(&mut self) -> Option<Vec<Rect>> {
        if let Some(i) = self.c.dpms_info().ok().and_then(|r| r.reply().ok()) {
            if i.state && u16::from(i.power_level) != 0 {
                return None;
            }
        }
        if let Some(i) = self.c.screensaver_query_info(self.root).ok().and_then(|r| r.reply().ok()) {
            if i.state == 1 {
                return None;
            }
        }
        if self.prop32(self.root, self.a._NET_SHOWING_DESKTOP).first() == Some(&1) {
            return Some(vec![]);
        }
        let desk = self.prop32(self.root, self.a._NET_CURRENT_DESKTOP).first().copied();
        let mut covers = vec![];
        for w in self.prop32(self.root, self.a._NET_CLIENT_LIST_STACKING) {
            if w == self.wall || w == self.panel || w == self.over || self.is_desktop(w) {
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
        Some(covers)
    }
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

