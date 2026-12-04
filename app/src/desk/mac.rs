//! macOS. The protein's window sits between the desktop picture and the icons.
//! The code box and the arrange layer sit just above the icons.

use super::{Ev, Key, Pointer, Rect, Res, Win, NOT_RUNNING, RUNNING};
use crate::font::Canvas;
use objc2::rc::{autoreleasepool, Retained};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_foundation::*;
use objc2_quartz_core::{CALayer, CATransaction};
use protein_engine::Rgb;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

define_class!(
    /// Borderless windows normally refuse the keyboard.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "ProteinWallpaperWindow"]
    struct Pane;

    impl Pane {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            // The panel and arrange layer need keys; the click-through
            // wallpaper must behave like Finder's desktop window.
            !self.ignoresMouseEvents()
        }
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            false
        }
    }
);

#[derive(Default)]
struct SpaceObserverIvars {
    changed: Cell<bool>,
}

define_class!(
    /// Records a Spaces change so the wallpaper can be presented on the new Space immediately.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ProteinWallpaperSpaceObserver"]
    #[ivars = SpaceObserverIvars]
    struct SpaceObserver;

    impl SpaceObserver {
        #[unsafe(method(spaceChanged:))]
        fn space_changed(&self, _notification: &NSNotification) {
            self.ivars().changed.set(true);
        }
    }
);

impl SpaceObserver {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SpaceObserverIvars::default());
        unsafe { msg_send![super(this), init] }
    }
}

/// Pictures are kept in squares, so small changes stay cheap.
const TILE: usize = 256;

fn collection_behavior() -> NSWindowCollectionBehavior {
    NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle
        | NSWindowCollectionBehavior::FullScreenNone
}

struct Surface {
    win: Retained<Pane>,
    scale: f64,
    w: usize,
    h: usize,
    px: RefCell<Vec<u8>>,
    tiles: RefCell<Vec<Option<Retained<CALayer>>>>,
    dirty: RefCell<Vec<bool>>,
}

impl Surface {
    fn new(mtm: MainThreadMarker, r: NSRect, level: isize, scale: f64, w: usize, h: usize) -> Surface {
        let win: Retained<Pane> = unsafe {
            msg_send![
                Pane::alloc(mtm), initWithContentRect: r, styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered, defer: false
            ]
        };
        unsafe { win.setReleasedWhenClosed(false) };
        win.setLevel(level);
        win.setOpaque(false);
        win.setBackgroundColor(Some(&NSColor::clearColor()));
        win.setHasShadow(false);
        win.setMovable(false);
        win.setHidesOnDeactivate(false);
        win.setCollectionBehavior(collection_behavior());
        win.setCanHide(false);
        win.setAnimationBehavior(NSWindowAnimationBehavior::None);
        win.setExcludedFromWindowsMenu(true);
        win.setMovableByWindowBackground(false);
        if let Some(v) = win.contentView() {
            v.setWantsLayer(true);
        }
        let s = Surface {
            win, scale, w: 0, h: 0, px: RefCell::default(), tiles: RefCell::default(), dirty: RefCell::default(),
        };
        s.sized(w, h)
    }

    /// The same window with room for a picture of another size.
    fn sized(mut self, w: usize, h: usize) -> Surface {
        for t in self.tiles.borrow().iter().flatten() {
            t.removeFromSuperlayer();
        }
        (self.w, self.h) = (w, h);
        let n = w.div_ceil(TILE) * h.div_ceil(TILE);
        self.px = RefCell::new(vec![0; w * h * 4]);
        self.tiles = RefCell::new(vec![None; n]);
        self.dirty = RefCell::new(vec![false; n]);
        self
    }

    /// Copy part of a picture; `from` is where this surface starts in it.
    fn put(&self, cv: &Canvas, r: Rect, from: (i32, i32)) {
        let mine = Rect { x: from.0, y: from.1, w: self.w as i32, h: self.h as i32 };
        let r = r.on(cv).intersect(mine);
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        let mut px = self.px.borrow_mut();
        let (x0, y0) = ((r.x - from.0) as usize, (r.y - from.1) as usize);
        let n = r.w as usize * 4;
        for y in 0..r.h as usize {
            let a = ((r.y as usize + y) * cv.w + r.x as usize) * 4;
            let b = ((y0 + y) * self.w + x0) * 4;
            px[b..b + n].copy_from_slice(&cv.px[a..a + n]);
        }
        let across = self.w.div_ceil(TILE);
        let mut dirty = self.dirty.borrow_mut();
        for ty in y0 / TILE..=(y0 + r.h as usize - 1) / TILE {
            for tx in x0 / TILE..=(x0 + r.w as usize - 1) / TILE {
                dirty[ty * across + tx] = true;
            }
        }
    }

    /// Hand the changed squares to the system.
    fn show(&self) {
        let Some(root) = self.win.contentView().and_then(|v| v.layer()) else { return };
        let across = self.w.div_ceil(TILE);
        let px = self.px.borrow();
        let mut tiles = self.tiles.borrow_mut();
        for (i, d) in self.dirty.borrow_mut().iter_mut().enumerate().filter(|d| *d.1) {
            *d = false;
            let (x, y) = (i % across * TILE, i / across * TILE);
            let (w, h) = (TILE.min(self.w - x), TILE.min(self.h - y));
            let mut part = Vec::with_capacity(w * h * 4);
            for row in y..y + h {
                let a = (row * self.w + x) * 4;
                part.extend_from_slice(&px[a..a + w * 4]);
            }
            let Some(img) = image(&part, w, h) else { continue };
            let layer = tiles[i].get_or_insert_with(|| {
                let l = CALayer::new();
                l.setContentsScale(self.scale);
                let s = self.scale;
                l.setFrame(CGRect {
                    origin: CGPoint { x: x as f64 / s, y: (self.h - y - h) as f64 / s },
                    size: CGSize { width: w as f64 / s, height: h as f64 / s },
                });
                root.addSublayer(&l);
                l
            });
            let img: &objc2::runtime::AnyObject = unsafe { &*(&*img as *const CGImage as *const objc2::runtime::AnyObject) };
            unsafe { layer.setContents(Some(img)) };
        }
    }

    /// Put the retained pixels back into every layer after macOS moves the
    /// window to another Space. The new copy may otherwise stay empty until
    /// animation happens to dirty a tile.
    fn present(&self) {
        self.dirty.borrow_mut().fill(true);
        self.win.setCollectionBehavior(collection_behavior());
        self.win.orderFrontRegardless();
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.win.orderOut(None);
    }
}

fn image(px: &[u8], w: usize, h: usize) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(px);
    let from = CGDataProvider::with_cf_data(Some(&data))?;
    let space = CGColorSpace::new_device_rgb()?;
    // Blue first in memory, already multiplied by strength.
    let info = CGBitmapInfo(CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0);
    unsafe {
        CGImage::new(
            w, h, 8, 32, w * 4, Some(&space), info, Some(&from), std::ptr::null(), false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

pub struct Desk {
    app: Retained<NSApplication>,
    mtm: MainThreadMarker,
    _lock: std::fs::File,
    screen: Cell<(Rect, Rect)>,
    wall: Option<Surface>,
    panel: Option<Surface>,
    over: Option<Surface>,
    panel_rect: Rect,
    /// Part of the panel in use; its window covers only that.
    shape: Cell<Rect>,
    events: RefCell<VecDeque<Ev>>,
    /// Last pointer position reported.
    at: Cell<(i32, i32)>,
    inside: Cell<bool>,
    had_keys: Cell<bool>,
    wheel: Cell<f64>,
    space_observer: Retained<SpaceObserver>,
}

fn lock_file() -> std::path::PathBuf {
    crate::config::cache_dir().join("running")
}

fn lock(f: &std::fs::File) -> bool {
    unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

pub fn stop() -> Result<(), String> {
    let p = lock_file();
    let held = std::fs::File::open(&p).is_ok_and(|f| !lock(&f));
    match std::fs::read_to_string(&p).ok().and_then(|s| s.trim().parse::<i32>().ok()).filter(|_| held) {
        Some(pid) => {
            unsafe { libc::kill(pid, libc::SIGTERM) };
            // The menu bar only takes a new colour once our window is gone.
            for _ in 0..40 {
                if std::fs::File::open(&p).is_ok_and(|f| lock(&f)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            picture::give_back();
            Ok(())
        }
        None => {
            // Left behind by a copy that crashed.
            picture::give_back();
            Err(NOT_RUNNING.into())
        }
    }
}

/// The Mac's own desktop picture. The menu bar takes its colour from it.
mod picture {
    use super::*;
    use crate::config::{write_atomic, Config};
    use std::path::{Path, PathBuf};

    const OURS: &str = "menu-bar-";

    fn dir() -> PathBuf {
        Config::path().parent().map(Path::to_path_buf).unwrap_or_default()
    }
    /// Remembers the user's picture: its address, how it is scaled, and the colour around it.
    fn saved() -> PathBuf {
        dir().join("desktop-picture.txt")
    }
    fn is_ours(url: &NSURL) -> bool {
        url.path().is_some_and(|p| {
            let p = PathBuf::from(p.to_string());
            p.parent().and_then(Path::file_name) == dir().file_name()
                && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(OURS))
        })
    }
    fn screen() -> Option<Retained<NSScreen>> {
        NSScreen::screens(MainThreadMarker::new()?).firstObject()
    }
    /// Let the change reach the system.
    pub fn settle() {
        let end = NSDate::dateWithTimeIntervalSinceNow(1.5);
        NSRunLoop::currentRunLoop().runUntilDate(&end);
    }

    pub fn needs_take(bg: Rgb) -> bool {
        let now = screen().and_then(|s| NSWorkspace::sharedWorkspace().desktopImageURLForScreen(&s));
        now.is_none_or(|u| !is_ours(&u) || u.lastPathComponent().is_none_or(|n| n.to_string() != name(bg)))
    }
    pub fn needs_give_back() -> bool {
        saved().exists()
    }
    fn name(bg: Rgb) -> String {
        format!("{OURS}{:02x}{:02x}{:02x}.png", bg.0, bg.1, bg.2)
    }

    /// Put a plain picture in place, but only once the user's own is remembered.
    pub fn take(bg: Rgb) -> Option<()> {
        let (screen, ws) = (screen()?, NSWorkspace::sharedWorkspace());
        let now = ws.desktopImageURLForScreen(&screen)?;
        if !is_ours(&now) {
            let opts = ws.desktopImageOptionsForScreen(&screen);
            let get = |k: &NSString| opts.as_ref().and_then(|o| o.objectForKey(k));
            let num = |k: &NSString| get(k).and_then(|v| v.downcast::<NSNumber>().ok());
            let scale = num(unsafe { NSWorkspaceDesktopImageScalingKey }).map_or("-".into(), |n| n.integerValue().to_string());
            let clip = num(unsafe { NSWorkspaceDesktopImageAllowClippingKey }).map_or("-".into(), |n| (n.boolValue() as u8).to_string());
            let fill = get(unsafe { NSWorkspaceDesktopImageFillColorKey })
                .and_then(|v| v.downcast::<NSColor>().ok())
                .and_then(|c| c.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()))
                .map_or("-".into(), |c| format!("{} {} {}", c.redComponent(), c.greenComponent(), c.blueComponent()));
            let text = format!("{}\n{scale}\n{clip}\n{fill}\n", now.absoluteString()?);
            write_atomic(&saved(), text.as_bytes()).ok()?;
        }
        let mut png = vec![];
        {
            let mut e = png::Encoder::new(&mut png, 64, 64);
            e.set_color(png::ColorType::Rgb);
            let mut w = e.write_header().ok()?;
            w.write_image_data(&[bg.0, bg.1, bg.2].repeat(64 * 64)).ok()?;
        }
        let file = dir().join(name(bg));
        write_atomic(&file, &png).ok()?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()));
        unsafe { ws.setDesktopImageURL_forScreen_options_error(&url, &screen, &NSDictionary::new()) }.ok()?;
        settle();
        Some(())
    }

    /// Put the user's own picture back, unless they have since picked another.
    pub fn give_back() -> Option<()> {
        let text = std::fs::read_to_string(saved()).ok()?;
        let (screen, ws) = (screen()?, NSWorkspace::sharedWorkspace());
        if !is_ours(&*ws.desktopImageURLForScreen(&screen)?) {
            return None;
        }
        let mut lines = text.lines();
        let url = NSURL::URLWithString(&NSString::from_str(lines.next()?))?;
        let (scale, clip, fill) = (lines.next()?, lines.next()?, lines.next()?);
        let mut keys: Vec<&NSString> = vec![];
        let mut vals: Vec<Retained<objc2::runtime::AnyObject>> = vec![];
        if let Ok(n) = scale.parse::<isize>() {
            keys.push(unsafe { NSWorkspaceDesktopImageScalingKey });
            vals.push(NSNumber::new_isize(n).into());
        }
        if clip != "-" {
            keys.push(unsafe { NSWorkspaceDesktopImageAllowClippingKey });
            vals.push(NSNumber::new_bool(clip == "1").into());
        }
        let c: Vec<f64> = fill.split(' ').filter_map(|v| v.parse().ok()).collect();
        if let [r, g, b] = c[..] {
            keys.push(unsafe { NSWorkspaceDesktopImageFillColorKey });
            vals.push(NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0).into());
        }
        let opts = NSDictionary::from_retained_objects(&keys, &vals);
        unsafe { ws.setDesktopImageURL_forScreen_options_error(&url, &screen, &opts) }.ok()?;
        settle();
        let _ = std::fs::remove_file(saved());
        Some(())
    }
}

impl Desk {
    pub fn open() -> Res<Desk> {
        let mtm = MainThreadMarker::new().ok_or("must start on the main thread")?;
        // One copy at a time.
        let p = lock_file();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&p)?;
        if !lock(&f) {
            return Err(RUNNING.into());
        }
        std::fs::write(&p, std::process::id().to_string())?;
        let app = NSApplication::sharedApplication(mtm);
        // No Dock icon, no menu bar.
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
        let space_observer = SpaceObserver::new(mtm);
        unsafe {
            NSWorkspace::sharedWorkspace().notificationCenter().addObserver_selector_name_object(
                &space_observer,
                sel!(spaceChanged:),
                Some(NSWorkspaceActiveSpaceDidChangeNotification),
                None,
            );
        }
        Ok(Desk {
            app, mtm, _lock: f, screen: Cell::default(), wall: None, panel: None, over: None,
            panel_rect: Rect::default(), shape: Cell::default(), events: RefCell::default(), at: Cell::new((-1, -1)),
            inside: Cell::new(false), had_keys: Cell::new(false), wheel: Cell::new(0.0),
            space_observer,
        })
    }

    fn main_screen(&self) -> Option<Retained<NSScreen>> {
        NSScreen::screens(self.mtm).firstObject()
    }
    fn backing(&self) -> f64 {
        self.main_screen().map_or(1.0, |s| s.backingScaleFactor())
    }
    /// Height of the main screen in points; macOS counts upwards from the bottom.
    fn tall(&self) -> f64 {
        self.main_screen().map_or(0.0, |s| s.frame().size.height)
    }
    /// From our pixels to the system's points.
    fn points(&self, r: Rect) -> NSRect {
        let s = self.backing();
        let size = NSSize::new(r.w as f64 / s, r.h as f64 / s);
        NSRect::new(NSPoint::new(r.x as f64 / s, self.tall() - r.y as f64 / s - size.height), size)
    }
    fn pixels(&self, p: NSPoint) -> (i32, i32) {
        let s = self.backing();
        ((p.x * s).floor() as i32, ((self.tall() - p.y) * s).floor() as i32)
    }

    pub fn scale(&self) -> f32 {
        self.backing() as f32
    }
    pub fn glass(&self) -> bool {
        true
    }

    fn look(&self) -> Option<(Rect, Rect)> {
        let m = self.main_screen()?;
        let (s, f, v) = (m.backingScaleFactor(), m.frame(), m.visibleFrame());
        let px = |v: f64| (v * s).round() as i32;
        let screen = Rect { x: 0, y: 0, w: px(f.size.width), h: px(f.size.height) };
        // Stay clear of the menu bar and the Dock.
        let top = f.size.height - (v.origin.y - f.origin.y) - v.size.height;
        let area = Rect { x: px(v.origin.x - f.origin.x), y: px(top), w: px(v.size.width), h: px(v.size.height) };
        let area = area.intersect(screen);
        Some((screen, if area.w > screen.w / 2 && area.h > screen.h / 2 { area } else { screen }))
    }

    pub fn measure(&self, _monitor: &str) -> Res<(Rect, Rect, Rect)> {
        let found = self.look().ok_or("no screen")?;
        self.screen.set(found);
        // Reach behind the Dock, but not the menu bar: its text must stay readable.
        let (screen, area) = found;
        Ok((screen, Rect { y: area.y, h: screen.h - area.y, ..screen }, area))
    }

    fn icons() -> isize {
        CGWindowLevelForKey(CGWindowLevelKey::DesktopIconWindowLevelKey) as isize
    }

    /// Make the menu bar blend in, or put things back. Our window has to be
    /// away for a moment, or the bar keeps its old colour; `layout` shows it again.
    pub fn match_bar(&self, on: bool, bg: Rgb) {
        if !(if on { picture::needs_take(bg) } else { picture::needs_give_back() }) {
            return;
        }
        autoreleasepool(|_| {
            if let Some(w) = &self.wall {
                w.win.orderOut(None);
            }
            if on { picture::take(bg) } else { picture::give_back() };
        });
    }

    pub fn make_windows(&mut self, screen: Rect, panel: Rect, bg: Rgb, field: bool) -> Res<()> {
        let below = CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey) as isize + 1;
        let s = self.backing();
        let wall = Surface::new(self.mtm, self.points(screen), below, s, screen.w as usize, screen.h as usize);
        // This window covers the complete screen with a solid background.
        // Telling WindowServer that it is opaque lets it retain the surface
        // while Spaces slide instead of briefly exposing the desktop below.
        wall.win.setOpaque(true);
        // Clicks on the wallpaper go to whatever is behind it.
        wall.win.setIgnoresMouseEvents(true);
        self.wall = Some(wall);
        self.panel = Some(Surface::new(self.mtm, self.points(panel), Self::icons() + 1, s, panel.w as usize, panel.h as usize));
        self.layout(screen, panel, bg, field)
    }

    pub fn layout(&mut self, screen: Rect, panel: Rect, bg: Rgb, field: bool) -> Res<()> {
        if let Some(mut w) = self.wall.take() {
            let k = |v: u8| v as f64 / 255.0;
            w.win.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(k(bg.0), k(bg.1), k(bg.2), 1.0)));
            w.win.setFrame_display(self.points(screen), true);
            if (w.w, w.h) != (screen.w as usize, screen.h as usize) || w.scale != self.backing() {
                w.scale = self.backing();
                w = w.sized(screen.w as usize, screen.h as usize);
            }
            w.win.orderFrontRegardless();
            self.wall = Some(w);
        }
        self.panel_rect = panel;
        let part = self.shape.get().intersect(Rect { x: 0, y: 0, ..panel });
        self.shape.set(if part.w > 0 && part.h > 0 { part } else { Rect { x: 0, y: 0, ..panel } });
        self.fit_panel();
        if let Some(p) = &self.panel {
            p.win.setIgnoresMouseEvents(!field);
            if field {
                p.win.orderFrontRegardless();
            } else {
                p.win.orderOut(None);
            }
        }
        Ok(())
    }

    /// The panel's window covers just the part in use, so it never blocks more
    /// of the desktop than needed.
    fn fit_panel(&mut self) {
        let part = self.shape.get();
        let at = Rect { x: self.panel_rect.x + part.x, y: self.panel_rect.y + part.y, ..part };
        if let Some(mut p) = self.panel.take() {
            p.win.setFrame_display(self.points(at), false);
            let scale = self.backing();
            if (p.w, p.h) != (part.w as usize, part.h as usize) || p.scale != scale {
                p.scale = scale;
                p = p.sized(part.w as usize, part.h as usize);
            }
            self.panel = Some(p);
        }
    }

    pub fn shape_panel(&mut self, r: Rect) -> Res<()> {
        self.shape.set(r);
        autoreleasepool(|_| {
            CATransaction::setDisableActions(true);
            self.fit_panel();
        });
        Ok(())
    }

    pub fn put(&self, win: Win, cv: &Canvas, r: Rect) -> Res<()> {
        let part = self.shape.get();
        match win {
            Win::Wall => self.wall.iter().for_each(|s| s.put(cv, r, (0, 0))),
            Win::Panel => self.panel.iter().for_each(|s| s.put(cv, r, (part.x, part.y))),
            Win::Over => self.over.iter().for_each(|s| s.put(cv, r, (0, 0))),
        }
        Ok(())
    }

    pub fn open_over(&mut self, screen: Rect, _bg: Rgb) -> Res<()> {
        let s = Surface::new(
            self.mtm, self.points(screen), Self::icons() + 2, self.backing(), screen.w as usize, screen.h as usize,
        );
        s.win.setAlphaValue(0.0);
        s.win.setIgnoresMouseEvents(false);
        self.over = Some(s);
        Ok(())
    }
    pub fn show_over(&self) -> Res<()> {
        if let Some(s) = &self.over {
            s.win.orderFrontRegardless();
            self.events.borrow_mut().push_back(Ev::Expose(Win::Over, self.screen.get().0));
        }
        Ok(())
    }
    pub fn over_opacity(&self, k: f32) -> Res<()> {
        self.over.iter().for_each(|s| s.win.setAlphaValue(k as f64));
        Ok(())
    }
    pub fn let_clicks_through(&self) -> Res<()> {
        self.over.iter().for_each(|s| s.win.setIgnoresMouseEvents(true));
        Ok(())
    }
    pub fn close_over(&mut self) -> Res<()> {
        self.over = None;
        Ok(())
    }

    pub fn focus(&self, w: Win) -> Res<()> {
        let s = if w == Win::Over { &self.over } else { &self.panel };
        if let Some(s) = s {
            #[allow(deprecated)]
            self.app.activateIgnoringOtherApps(true);
            s.win.makeKeyWindow();
            self.had_keys.set(w == Win::Panel);
        }
        Ok(())
    }
    pub fn cursor(&self, p: Pointer) -> Res<()> {
        match p {
            Pointer::Arrow => NSCursor::arrowCursor().set(),
            Pointer::Text => NSCursor::IBeamCursor().set(),
            Pointer::Hand => NSCursor::pointingHandCursor().set(),
        }
        Ok(())
    }
    pub fn paste(&self) -> Res<()> {
        let text = unsafe { NSPasteboard::generalPasteboard().stringForType(NSPasteboardTypeString) };
        if let Some(t) = text {
            self.events.borrow_mut().push_back(Ev::Pasted(t.to_string().chars().take(64).collect()));
        }
        Ok(())
    }
    pub fn pointer(&self) -> Res<(i32, i32)> {
        Ok(self.pixels(NSEvent::mouseLocation()))
    }

    pub fn flush(&self) -> Res<()> {
        autoreleasepool(|_| {
            CATransaction::begin();
            // Changes appear at once instead of fading.
            CATransaction::setDisableActions(true);
            for s in [&self.wall, &self.panel, &self.over].into_iter().flatten() {
                s.show();
            }
            CATransaction::commit();
            CATransaction::flush();
        });
        Ok(())
    }

    pub fn wait(&self, time: Duration) -> Res<()> {
        // The pointer is looked at, not announced, so never sleep long.
        let time = time.min(Duration::from_millis(40));
        if !time.is_zero() && self.events.borrow().is_empty() {
            autoreleasepool(|_| self.pump(Instant::now() + time));
        }
        Ok(())
    }

    /// Take system events until there are none, waiting at most until `end`.
    fn pump(&self, end: Instant) {
        loop {
            let left = end.saturating_duration_since(Instant::now()).as_secs_f64();
            let until = NSDate::dateWithTimeIntervalSinceNow(left);
            let e = unsafe {
                self.app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), NSDefaultRunLoopMode, true)
            };
            let Some(e) = e else { return };
            if !self.translate(&e) {
                self.app.sendEvent(&e);
            }
            if !self.events.borrow().is_empty() {
                return;
            }
        }
    }

    /// True if the event was ours and needs nothing more.
    fn translate(&self, e: &NSEvent) -> bool {
        let Some(w) = e.window(self.mtm) else { return false };
        let is = |s: &Option<Surface>| s.as_ref().is_some_and(|s| std::ptr::eq::<NSWindow>(&**s.win, &*w));
        let win = if is(&self.panel) {
            Win::Panel
        } else if is(&self.over) {
            Win::Over
        } else {
            return false;
        };
        let (f, p) = (w.frame(), e.locationInWindow());
        let (gx, gy) = self.pixels(NSPoint::new(f.origin.x + p.x, f.origin.y + p.y));
        let (x, y) = if win == Win::Panel { (gx - self.panel_rect.x, gy - self.panel_rect.y) } else { (gx, gy) };
        let flags = e.modifierFlags();
        let shift = flags.contains(NSEventModifierFlags::Shift);
        // Control-click is the Mac's other way to right-click.
        let other = flags.contains(NSEventModifierFlags::Control);
        let push = |e: Ev| self.events.borrow_mut().push_back(e);
        let kind = e.r#type();
        match kind {
            NSEventType::LeftMouseDown => push(Ev::Press { win, x, y, button: if other { 3 } else { 1 }, shift }),
            NSEventType::RightMouseDown => push(Ev::Press { win, x, y, button: 3, shift }),
            NSEventType::LeftMouseUp | NSEventType::RightMouseUp => push(Ev::Release(win)),
            NSEventType::MouseMoved | NSEventType::LeftMouseDragged | NSEventType::RightMouseDragged => push(Ev::Move(win, x, y)),
            NSEventType::ScrollWheel => {
                // Trackpads send many small steps; a wheel sends whole ones.
                let d = e.scrollingDeltaY();
                let mut turn = self.wheel.get() + if e.hasPreciseScrollingDeltas() { d / 14.0 } else { d.signum() * d.abs().max(1.0).min(3.0) };
                while turn.abs() >= 1.0 {
                    push(Ev::Press { win, x, y, button: if turn > 0.0 { 4 } else { 5 }, shift });
                    turn -= turn.signum();
                }
                self.wheel.set(turn);
            }
            NSEventType::KeyDown => {
                let command = flags.contains(NSEventModifierFlags::Command);
                let text = e.charactersIgnoringModifiers().map(|s| s.to_string()).unwrap_or_default();
                match e.keyCode() {
                    36 | 76 => push(Ev::Key(win, Key::Enter)),
                    53 => push(Ev::Key(win, Key::Esc)),
                    51 => push(Ev::Key(win, Key::Back)),
                    _ if command => {
                        if text.eq_ignore_ascii_case("v") {
                            push(Ev::Key(win, Key::Paste));
                        }
                    }
                    _ => {
                        let typed = e.characters().map(|s| s.to_string()).unwrap_or_default();
                        for c in typed.chars().filter(|c| (' '..='~').contains(c)) {
                            push(Ev::Key(win, Key::Char(c)));
                        }
                    }
                }
            }
            NSEventType::KeyUp => {}
            _ => return false,
        }
        true
    }

    pub fn poll(&mut self) -> Res<Option<Ev>> {
        self.present_new_space();
        if let Some(e) = self.events.borrow_mut().pop_front() {
            return Ok(Some(e));
        }
        autoreleasepool(|_| {
            self.pump(Instant::now());
            // macOS only announces pointer moves to the active program.
            let (gx, gy) = self.pixels(NSEvent::mouseLocation());
            let part = self.shape.get();
            let (x, y) = (gx - self.panel_rect.x, gy - self.panel_rect.y);
            let visible = self.panel.as_ref().is_some_and(|p| p.win.isVisible()) && self.over.is_none();
            let inside = visible && part.has(x, y) && self.free_at(gx, gy);
            if inside && (!self.inside.get() || self.at.get() != (x, y)) {
                self.events.borrow_mut().push_back(Ev::Move(Win::Panel, x, y));
            } else if !inside && self.inside.get() {
                self.events.borrow_mut().push_back(Ev::Leave);
                NSCursor::arrowCursor().set();
            }
            self.inside.set(inside);
            self.at.set((x, y));
            if self.had_keys.get() && self.panel.as_ref().is_some_and(|p| !p.win.isKeyWindow()) && !self.app.isActive() {
                self.had_keys.set(false);
                self.events.borrow_mut().push_back(Ev::Blur);
            }
        });
        self.present_new_space();
        Ok(self.events.borrow_mut().pop_front())
    }

    fn present_new_space(&self) {
        if !self.space_observer.ivars().changed.replace(false) {
            return;
        }
        if let Some(w) = &self.wall {
            w.present();
            self.events.borrow_mut().push_back(Ev::Expose(Win::Wall, self.screen.get().0));
        }
        if let Some(p) = &self.panel {
            if p.win.isVisible() {
                p.present();
                self.events.borrow_mut().push_back(Ev::Expose(Win::Panel, self.panel_rect));
            }
        }
    }

    /// Is the panel the topmost window at this point?
    fn free_at(&self, x: i32, y: i32) -> bool {
        if self.at.get() == (x - self.panel_rect.x, y - self.panel_rect.y) && self.inside.get() {
            return true;
        }
        !windows().iter().any(|r| {
            let s = self.backing();
            let p = (x as f64 / s, y as f64 / s);
            p.0 >= r.0 && p.1 >= r.1 && p.0 < r.0 + r.2 && p.1 < r.1 + r.3
        })
    }

    pub fn restack(&mut self) -> Res<()> {
        let was = self.screen.get();
        if let Some(now) = autoreleasepool(|_| self.look()) {
            if was.0.w > 0 && now != was {
                self.events.borrow_mut().push_back(if now.0 != was.0 { Ev::Screen } else { Ev::Area });
            }
        }
        Ok(())
    }

    pub fn covers(&mut self) -> Option<Vec<Rect>> {
        if CGDisplayIsAsleep(CGMainDisplayID()) {
            return None;
        }
        let s = self.backing();
        let px = |v: f64| (v * s).round() as i32;
        Some(windows().into_iter().map(|r| Rect { x: px(r.0), y: px(r.1), w: px(r.2), h: px(r.3) }).collect())
    }
}

/// Where every normal window on screen is, in points from the top left.
fn windows() -> Vec<(f64, f64, f64, f64)> {
    autoreleasepool(|_| {
        let opt = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let Some(list) = CGWindowListCopyWindowInfo(opt, 0) else { return vec![] };
        // The two kinds of list are the same thing to the system.
        let list: &NSArray<NSDictionary<NSString, NSObject>> = unsafe { &*(&*list as *const _ as *const _) };
        let num = |d: &NSDictionary<NSString, NSObject>, k: &str| -> Option<f64> {
            d.objectForKey(&NSString::from_str(k))?.downcast::<NSNumber>().ok().map(|n| n.doubleValue())
        };
        list.iter()
            .filter(|d| num(d, "kCGWindowLayer") == Some(0.0) && num(d, "kCGWindowAlpha") != Some(0.0))
            .filter_map(|d| {
                let b = d.objectForKey(&NSString::from_str("kCGWindowBounds"))?;
                let b: &NSDictionary<NSString, NSObject> = unsafe { &*(&*b as *const NSObject as *const _) };
                Some((num(b, "X")?, num(b, "Y")?, num(b, "Width")?, num(b, "Height")?))
            })
            .collect()
    })
}
