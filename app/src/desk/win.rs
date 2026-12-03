//! Windows 10 and 11. The protein is drawn in the desktop's own window, under
//! the icons. The code box and the arrange layer are see-through windows kept
//! at the bottom of the pile, just above the desktop.

use super::{Ev, Key, Pointer, Rect, Res, Win, NOT_RUNNING, RUNNING};
use crate::font::Canvas;
use protein_engine::Rgb;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const PANEL_CLASS: &str = "AsciiProteinWallpaperPanel";

thread_local! {
    static EVENTS: RefCell<VecDeque<Ev>> = const { RefCell::new(VecDeque::new()) };
    /// Wall, panel, arrange layer.
    static WINS: Cell<[HWND; 3]> = const { Cell::new([null_mut(); 3]) };
    static CURSOR: Cell<Pointer> = const { Cell::new(Pointer::Arrow) };
    static WHEEL: Cell<i32> = const { Cell::new(0) };
}

fn push(e: Ev) {
    EVENTS.with(|q| q.borrow_mut().push_back(e));
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn class_of(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// A see-through window's picture.
struct Glass {
    hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    bits: *mut u8,
    w: i32,
    h: i32,
    dirty: Cell<Option<Rect>>,
    alpha: Cell<u8>,
    /// Only this part exists for the mouse; None means all of it.
    shape: Cell<Option<Rect>>,
}
impl Glass {
    fn new(hwnd: HWND, w: i32, h: i32) -> Glass {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &info(w, h), DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            SelectObject(dc, bmp);
            Glass { hwnd, dc, bmp, bits: bits as *mut u8, w, h, dirty: Cell::new(None), alpha: Cell::new(255), shape: Cell::new(None) }
        }
    }
    fn mark(&self, r: Rect) {
        let d = self.dirty.get().unwrap_or(r);
        let (x, y) = (d.x.min(r.x), d.y.min(r.y));
        self.dirty.set(Some(Rect { x, y, w: (d.x + d.w).max(r.x + r.w) - x, h: (d.y + d.h).max(r.y + r.h) - y }));
    }
    fn put(&self, cv: &Canvas, r: Rect) {
        let r = r.on(cv).intersect(Rect { x: 0, y: 0, w: self.w, h: self.h });
        if r.w <= 0 || r.h <= 0 || self.bits.is_null() {
            return;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize) };
        for y in r.y..r.y + r.h {
            let from = (y as usize * cv.w + r.x as usize) * 4;
            let to = (y * self.w + r.x) as usize * 4;
            let n = r.w as usize * 4;
            out[to..to + n].copy_from_slice(&cv.px[from..from + n]);
            if let Some(s) = self.shape.get() {
                // Fully clear pixels let clicks through, so inside the shape
                // nothing may be fully clear, and outside everything is.
                for (i, p) in out[to..to + n].chunks_exact_mut(4).enumerate() {
                    if !s.has(r.x + i as i32, y) {
                        p.fill(0);
                    } else if p[3] == 0 {
                        p[3] = 1;
                    }
                }
            }
        }
        self.mark(r);
    }
    fn show(&self) {
        let Some(r) = self.dirty.take() else { return };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: self.alpha.get(), AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = SIZE { cx: self.w, cy: self.h };
        let src = POINT { x: 0, y: 0 };
        let dirty = RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
        let u = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: null_mut(), pptDst: null(), psize: &size, hdcSrc: self.dc, pptSrc: &src, crKey: 0,
            pblend: &blend, dwFlags: ULW_ALPHA, prcDirty: &dirty,
        };
        unsafe { UpdateLayeredWindowIndirect(self.hwnd, &u) };
    }
}
impl Drop for Glass {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.dc);
            DeleteObject(self.bmp);
        }
    }
}

fn info(w: i32, h: i32) -> BITMAPINFO {
    let mut b: BITMAPINFO = unsafe { std::mem::zeroed() };
    b.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    b.bmiHeader.biWidth = w;
    b.bmiHeader.biHeight = -h; // top row first
    b.bmiHeader.biPlanes = 1;
    b.bmiHeader.biBitCount = 32;
    b
}

pub struct Desk {
    wall: HWND,
    panel: Option<Glass>,
    over: Option<Glass>,
    screen: Rect,
}

pub fn stop() -> Result<(), String> {
    unsafe {
        let h = FindWindowW(wide(PANEL_CLASS).as_ptr(), null());
        if h.is_null() {
            return Err(NOT_RUNNING.into());
        }
        PostMessageW(h, WM_CLOSE, 0, 0);
    }
    Ok(())
}

impl Desk {
    pub fn open() -> Res<Desk> {
        unsafe {
            // One copy at a time. The handle stays open until the program ends.
            CreateMutexW(null(), 0, wide("AsciiProteinWallpaper").as_ptr());
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return Err(RUNNING.into());
            }
            for (name, cursor) in [(PANEL_CLASS, null_mut()), ("AsciiProteinWallpaper", LoadCursorW(null_mut(), IDC_ARROW))] {
                let name = wide(name);
                let mut c: WNDCLASSW = std::mem::zeroed();
                c.lpfnWndProc = Some(on_message);
                c.hInstance = GetModuleHandleW(null());
                c.hCursor = cursor;
                c.lpszClassName = name.as_ptr();
                RegisterClassW(&c);
            }
        }
        Ok(Desk { wall: null_mut(), panel: None, over: None, screen: Rect::default() })
    }

    pub fn scale(&self) -> f32 {
        (unsafe { GetDpiForSystem() } as f32 / 96.0).clamp(0.75, 4.0)
    }
    pub fn glass(&self) -> bool {
        true
    }

    /// The main screen, and the part of it the taskbar leaves free.
    pub fn measure(&self, _monitor: &str) -> Res<(Rect, Rect, Rect)> {
        unsafe {
            let screen = Rect { x: 0, y: 0, w: GetSystemMetrics(SM_CXSCREEN), h: GetSystemMetrics(SM_CYSCREEN) };
            let mut r: RECT = std::mem::zeroed();
            let mut area = screen;
            if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut RECT as *mut _, 0) != 0 {
                let a = Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }.intersect(screen);
                if a.w > screen.w / 2 && a.h > screen.h / 2 {
                    area = a;
                }
            }
            Ok((screen, screen, area))
        }
    }

    fn create(&self, class: &str, r: Rect, ex: u32) -> HWND {
        unsafe {
            CreateWindowExW(
                ex, wide(class).as_ptr(), wide("ASCII Protein Wallpaper").as_ptr(), WS_POPUP, r.x, r.y, r.w, r.h,
                null_mut(), null_mut(), GetModuleHandleW(null()), null(),
            )
        }
    }

    /// Only macOS colors its bar from the desktop picture.
    pub fn match_bar(&self, _on: bool, _bg: Rgb) {}

    pub fn make_windows(&mut self, screen: Rect, panel: Rect, _bg: Rgb, field: bool) -> Res<()> {
        self.screen = screen;
        self.make_wall()?;
        let h = self.create(PANEL_CLASS, panel, WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
        if h.is_null() {
            return Err("cannot make the code box".into());
        }
        set_win(1, h);
        self.panel = Some(Glass::new(h, panel.w, panel.h));
        self.show_panel(field);
        Ok(())
    }

    /// Put the protein's window inside the desktop, behind the icons.
    fn make_wall(&mut self) -> Res<()> {
        unsafe {
            let progman = FindWindowW(wide("Progman").as_ptr(), null());
            if progman.is_null() {
                return Err("the Windows desktop is not ready".into());
            }
            // Asks the desktop to make room between the picture and the icons.
            SendMessageTimeoutW(progman, 0x052C, 0xD, 1, SMTO_NORMAL, 1000, null_mut());
            let defview = wide("SHELLDLL_DefView");
            let in_progman = FindWindowExW(progman, null_mut(), defview.as_ptr(), null());
            // Newest Windows 11 keeps the icons and the gap in one window. Before
            // that, the gap is a window of its own behind the icons.
            let mut parent = progman;
            if in_progman.is_null() {
                let mut top = null_mut();
                loop {
                    top = FindWindowExW(null_mut(), top, null(), null());
                    if top.is_null() {
                        break;
                    }
                    if !FindWindowExW(top, null_mut(), defview.as_ptr(), null()).is_null() {
                        let gap = FindWindowExW(null_mut(), top, wide("WorkerW").as_ptr(), null());
                        if !gap.is_null() {
                            parent = gap;
                        }
                        break;
                    }
                }
            }
            let h = self.create(
                "AsciiProteinWallpaper", self.screen, WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            );
            if h.is_null() {
                return Err("cannot make the wallpaper window".into());
            }
            SetWindowLongPtrW(h, GWL_STYLE, WS_CHILD as isize);
            SetParent(h, parent);
            SetLayeredWindowAttributes(h, 0, 255, LWA_ALPHA);
            self.wall = h;
            set_win(0, h);
            let after = if in_progman.is_null() { HWND_TOP } else { in_progman };
            let at = self.inside(parent);
            SetWindowPos(h, after, at.x, at.y, at.w, at.h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            if !in_progman.is_null() {
                // The desktop's own picture must stay behind ours.
                let own = FindWindowExW(progman, null_mut(), wide("WorkerW").as_ptr(), null());
                if !own.is_null() {
                    SetWindowPos(own, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
            Ok(())
        }
    }

    /// The main screen, as seen from inside this window.
    fn inside(&self, parent: HWND) -> Rect {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { ScreenToClient(parent, &mut p) };
        Rect { x: p.x, y: p.y, ..self.screen }
    }

    fn show_panel(&self, on: bool) {
        if let Some(p) = &self.panel {
            unsafe {
                ShowWindow(p.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
                SetWindowPos(p.hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    pub fn shape_panel(&self, r: Rect) -> Res<()> {
        if let Some(p) = &self.panel {
            p.shape.set(Some(r));
        }
        Ok(())
    }

    pub fn layout(&mut self, screen: Rect, panel: Rect, _bg: Rgb, field: bool) -> Res<()> {
        self.screen = screen;
        unsafe {
            let at = self.inside(GetParent(self.wall));
            SetWindowPos(self.wall, null_mut(), at.x, at.y, at.w, at.h, SWP_NOACTIVATE | SWP_NOZORDER);
            if let Some(p) = self.panel.take() {
                SetWindowPos(p.hwnd, null_mut(), panel.x, panel.y, panel.w, panel.h, SWP_NOACTIVATE | SWP_NOZORDER);
                self.panel = Some(if (p.w, p.h) == (panel.w, panel.h) {
                    p
                } else {
                    let g = Glass::new(p.hwnd, panel.w, panel.h);
                    g.shape.set(p.shape.get());
                    g
                });
            }
        }
        self.show_panel(field);
        Ok(())
    }

    pub fn put(&self, win: Win, cv: &Canvas, r: Rect) -> Res<()> {
        match win {
            Win::Panel => self.panel.iter().for_each(|g| g.put(cv, r)),
            Win::Over => self.over.iter().for_each(|g| g.put(cv, r)),
            Win::Wall => {
                let r = r.on(cv);
                if r.w > 0 && r.h > 0 {
                    unsafe {
                        let dc = GetDC(self.wall);
                        let from = &cv.px[r.y as usize * cv.w * 4..];
                        SetDIBitsToDevice(
                            dc, r.x, r.y, r.w as u32, r.h as u32, r.x, 0, 0, r.h as u32, from.as_ptr() as *const _,
                            &info(cv.w as i32, r.h), DIB_RGB_COLORS,
                        );
                        ReleaseDC(self.wall, dc);
                    }
                }
            }
        }
        Ok(())
    }

    pub fn open_over(&mut self, screen: Rect, _bg: Rgb) -> Res<()> {
        // A window as big as the screen counts as full screen and hides the
        // taskbar. The taskbar covers the part left out here.
        let area = self.measure("")?.1;
        let screen = Rect { h: (area.y + area.h).min(screen.h - 1), ..screen };
        let h = self.create("AsciiProteinWallpaper", screen, WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
        if h.is_null() {
            return Err("cannot make the arrange layer".into());
        }
        set_win(2, h);
        let g = Glass::new(h, screen.w, screen.h);
        g.alpha.set(0);
        self.over = Some(g);
        Ok(())
    }
    pub fn show_over(&self) -> Res<()> {
        if let Some(g) = &self.over {
            unsafe { ShowWindow(g.hwnd, SW_SHOWNOACTIVATE) };
            self.settle();
            push(Ev::Expose(Win::Over, self.screen));
        }
        Ok(())
    }
    pub fn over_opacity(&self, k: f32) -> Res<()> {
        if let Some(g) = &self.over {
            g.alpha.set((k.clamp(0.0, 1.0) * 255.0).round() as u8);
            g.mark(Rect { x: 0, y: 0, w: g.w, h: g.h });
        }
        Ok(())
    }
    pub fn let_clicks_through(&self) -> Res<()> {
        if let Some(g) = &self.over {
            unsafe {
                ReleaseCapture();
                let ex = GetWindowLongPtrW(g.hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(g.hwnd, GWL_EXSTYLE, ex | WS_EX_TRANSPARENT as isize);
            }
        }
        Ok(())
    }
    pub fn close_over(&mut self) -> Res<()> {
        if let Some(g) = self.over.take() {
            set_win(2, null_mut());
            unsafe { DestroyWindow(g.hwnd) };
        }
        Ok(())
    }

    /// Arrange layer above the panel, both under every normal window.
    fn settle(&self) {
        let low = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        for g in [&self.over, &self.panel].into_iter().flatten() {
            unsafe { SetWindowPos(g.hwnd, HWND_BOTTOM, 0, 0, 0, 0, low) };
        }
    }

    pub fn focus(&self, w: Win) -> Res<()> {
        let g = if w == Win::Over { &self.over } else { &self.panel };
        if let Some(g) = g {
            unsafe {
                SetForegroundWindow(g.hwnd);
                SetFocus(g.hwnd);
            }
            self.settle();
        }
        Ok(())
    }
    pub fn cursor(&self, p: Pointer) -> Res<()> {
        CURSOR.set(p);
        set_cursor();
        Ok(())
    }
    pub fn paste(&self) -> Res<()> {
        unsafe {
            if OpenClipboard(null_mut()) != 0 {
                let h = GetClipboardData(13); // Unicode text
                if !h.is_null() {
                    let p = GlobalLock(h) as *const u16;
                    if !p.is_null() {
                        let max = (GlobalSize(h) / 2).min(64);
                        let s = std::slice::from_raw_parts(p, max);
                        let n = s.iter().position(|c| *c == 0).unwrap_or(max);
                        push(Ev::Pasted(String::from_utf16_lossy(&s[..n])));
                        GlobalUnlock(h);
                    }
                }
                CloseClipboard();
            }
        }
        Ok(())
    }
    pub fn pointer(&self) -> Res<(i32, i32)> {
        let mut p = POINT { x: -1, y: -1 };
        unsafe { GetCursorPos(&mut p) };
        Ok((p.x, p.y))
    }
    pub fn flush(&self) -> Res<()> {
        for g in [&self.panel, &self.over].into_iter().flatten() {
            g.show();
        }
        Ok(())
    }
    pub fn wait(&self, time: Duration) -> Res<()> {
        let ms = time.as_micros().div_ceil(1000) as u32;
        if ms > 0 && EVENTS.with(|q| q.borrow().is_empty()) {
            unsafe { MsgWaitForMultipleObjectsEx(0, null(), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        }
        Ok(())
    }
    pub fn poll(&mut self) -> Res<Option<Ev>> {
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if m.message == WM_QUIT {
                    std::process::exit(0);
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        Ok(EVENTS.with(|q| q.borrow_mut().pop_front()))
    }

    /// Windows' desktop can restart by itself, taking our window with it.
    pub fn restack(&mut self) -> Res<()> {
        if unsafe { IsWindow(self.wall) } == 0 && self.make_wall().is_ok() {
            push(Ev::Screen);
        }
        Ok(())
    }

    pub fn covers(&mut self) -> Option<Vec<Rect>> {
        unsafe extern "system" fn each(h: HWND, out: LPARAM) -> i32 {
            unsafe {
                let out = &mut *(out as *mut Vec<Rect>);
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
                let mut hidden = 0u32;
                DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut hidden as *mut u32 as *mut _, 4);
                let skip = IsWindowVisible(h) == 0 || IsIconic(h) != 0 || hidden != 0
                    // Overlays that cover the screen without hiding it.
                    || ex & (WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) != 0
                    || matches!(class_of(h).as_str(), "Progman" | "WorkerW");
                let mut r: RECT = std::mem::zeroed();
                let size = size_of::<RECT>() as u32;
                if !skip && DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut RECT as *mut _, size) == 0 {
                    out.push(Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top });
                }
                1
            }
        }
        let mut out: Vec<Rect> = vec![];
        unsafe { EnumWindows(Some(each), &mut out as *mut Vec<Rect> as LPARAM) };
        Some(out)
    }
}

fn set_win(i: usize, h: HWND) {
    let mut w = WINS.get();
    w[i] = h;
    WINS.set(w);
}

fn set_cursor() {
    let id = match CURSOR.get() {
        Pointer::Arrow => IDC_ARROW,
        Pointer::Text => IDC_IBEAM,
        Pointer::Hand => IDC_HAND,
    };
    unsafe { SetCursor(LoadCursorW(null_mut(), id)) };
}

unsafe extern "system" fn on_message(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let wins = WINS.get();
    let win = [Win::Wall, Win::Panel, Win::Over].into_iter().zip(wins).find(|w| w.1 == h).map(|w| w.0);
    let pos = (lp as i16 as i32, (lp >> 16) as i16 as i32);
    let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
    let press = |button| {
        if let Some(win) = win {
            push(Ev::Press { win, x: pos.0, y: pos.1, button, shift });
        }
    };
    unsafe {
        match msg {
            WM_PAINT => {
                let mut r: RECT = std::mem::zeroed();
                if GetUpdateRect(h, &mut r, 0) != 0 {
                    if let Some(w) = win {
                        push(Ev::Expose(w, Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }));
                    }
                }
                ValidateRect(h, null());
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_WINDOWPOSCHANGING if matches!(win, Some(Win::Panel)) => {
                // Taking the keyboard must not lift it over other windows.
                let p = &mut *(lp as *mut WINDOWPOS);
                if p.flags & SWP_NOZORDER == 0 {
                    p.hwndInsertAfter = HWND_BOTTOM;
                }
            }
            WM_MOUSEMOVE => {
                if let Some(w) = win {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut t);
                    push(Ev::Move(w, pos.0, pos.1));
                }
                return 0;
            }
            WM_MOUSELEAVE => {
                if win == Some(Win::Panel) {
                    push(Ev::Leave);
                }
                return 0;
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                SetCapture(h);
                press(if msg == WM_LBUTTONDOWN { 1 } else { 3 });
                return 0;
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                ReleaseCapture();
                if let Some(w) = win {
                    push(Ev::Release(w));
                }
                return 0;
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT { x: pos.0, y: pos.1 };
                ScreenToClient(h, &mut p);
                let mut turn = WHEEL.get() + (wp >> 16) as i16 as i32;
                while turn.abs() >= 120 {
                    if let Some(win) = win {
                        push(Ev::Press { win, x: p.x, y: p.y, button: if turn > 0 { 4 } else { 5 }, shift });
                    }
                    turn -= 120 * turn.signum();
                }
                WHEEL.set(turn);
                return 0;
            }
            WM_SETCURSOR if win == Some(Win::Panel) => {
                set_cursor();
                return 1;
            }
            WM_KEYDOWN => {
                let key = match wp as u16 {
                    VK_RETURN => Some(Key::Enter),
                    VK_ESCAPE => Some(Key::Esc),
                    VK_BACK => Some(Key::Back),
                    VK_V if GetKeyState(VK_CONTROL as i32) < 0 => Some(Key::Paste),
                    _ => None,
                };
                if let (Some(w), Some(k)) = (win, key) {
                    push(Ev::Key(w, k));
                }
                return 0;
            }
            WM_CHAR => {
                if let (Some(w), Some(c)) = (win, char::from_u32(wp as u32).filter(|c| !c.is_control())) {
                    push(Ev::Key(w, Key::Char(c)));
                }
                return 0;
            }
            WM_KILLFOCUS if win == Some(Win::Panel) => push(Ev::Blur),
            WM_DISPLAYCHANGE if win == Some(Win::Panel) => push(Ev::Screen),
            WM_SETTINGCHANGE if win == Some(Win::Panel) => push(Ev::Area),
            WM_CLOSE | WM_ENDSESSION => std::process::exit(0),
            _ => {}
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}
