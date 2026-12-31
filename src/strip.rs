//! The group buttons on the taskbar: one small child window inside every taskbar, next to its Start button.
//!
//! A child window has no button and no place in Alt+Tab, hides together with the taskbar, and needs no pinning.
//! DECISION: groups never get windows of their own with a taskbar button. Whatever has such a button is in Alt+Tab too,
//! and the user does not want groups there, nor to pin them by hand (2026-12-31).
//! The price: Windows ties the input of this thread to Explorer's taskbar thread, so a stall here would stall the
//! taskbar. Hence a thread of its own that only draws and reports; popups, menus, files and icons live elsewhere.
//!
//! Learned from open-source tools that live in the taskbar: hosting (winstats, MIT), following the "Start" child window
//! (TrafficMonitor), which messages to answer at once so no other tool can freeze the taskbar through us, and staying
//! above its XAML layer (FluentFlyout). Written from scratch; no code copied.
use crate::{
    drop::{self, DropTarget, Dropped},
    icons::Pixels,
    shell,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Mutex, mpsc::{Receiver, Sender, channel}},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{Com::*, LibraryLoader::*, Threading::*, Variant::VARIANT},
        UI::{Accessibility::*, Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

const HOST: PCWSTR = w!("BarStackStripHost");
const BAR: PCWSTR = w!("BarStackStrip");
const WM_UPDATE: u32 = WM_APP + 1;
const WM_PROBED: u32 = WM_APP + 2;
/// Taskbar buttons are 44 wide with a 24 pixel picture, at 100% scale.
const CELL: f32 = 44.0;
pub const ICON: f32 = 24.0;
/// Room for the weather/Widgets button in the left corner, until its real width is known.
const WIDGETS: f32 = 164.0;
const DRAG_START: i32 = 5;
const DRAG_HOVER: Duration = Duration::from_millis(400);

#[derive(Debug)]
pub enum StripEv {
    /// The point is the middle of the button, on screen.
    Click(String, POINT),
    Menu(String, POINT),
    /// The pointer moved onto a button, or left the strip.
    Hover(Option<(String, POINT)>),
    /// Something is being dragged over a button and waits there.
    DragOver(String, POINT),
    Drop(String, Vec<Dropped>),
    Move(String, usize),
    /// The "more" button, with the groups it stands for.
    More(Vec<String>, POINT),
}

#[derive(Clone)]
pub struct Button {
    pub id: String,
    pub name: String,
    /// By size in pixels.
    pub icons: HashMap<u32, Arc<Pixels>>,
}

#[derive(Default)]
pub struct Shared {
    pub buttons: Vec<Button>,
    /// The group whose popup is open.
    pub open: Option<String>,
    pub light: bool,
    pub animate: bool,
}

pub struct Strip {
    shared: Arc<Mutex<Shared>>,
    host: HWND,
    pub events: Receiver<StripEv>,
}

impl Strip {
    pub fn start(notify: impl Fn() + Send + 'static) -> Strip {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, events) = channel();
        let (ready, host) = channel();
        let data = shared.clone();
        std::thread::spawn(move || run(data, tx, Box::new(notify), ready));
        Strip { shared, host: HWND(host.recv().unwrap_or_default() as _), events }
    }

    pub fn update(&self, change: impl FnOnce(&mut Shared)) {
        change(&mut self.shared.lock().unwrap());
        let _ = unsafe { PostMessageW(Some(self.host), WM_UPDATE, WPARAM(0), LPARAM(0)) };
    }
}

/// Which buttons fit between `left` and `right`: (x of the first, how many groups, whether a "more" button follows).
fn arrange(left: i32, right: i32, cell: i32, n: usize) -> Option<(i32, usize, bool)> {
    let fit = ((right - left) / cell).max(0) as usize;
    match (n, fit) {
        (0, _) | (_, 0) => None,
        _ if n <= fit => Some((right - n as i32 * cell, n, false)),
        _ => Some((right - fit as i32 * cell, fit - 1, true)),
    }
}

// ---------------------------------------------------------------- drawing (premultiplied BGRA, plain memory)

struct Canvas {
    dc: HDC,
    bmp: HBITMAP,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Option<Canvas> {
        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let dc = CreateCompatibleDC(None);
            let Ok(bmp) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            SelectObject(dc, bmp.into());
            Some(Canvas { dc, bmp, bits: bits as _, w, h })
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bmp.into());
        }
    }
}

/// `src` over `dst`, both premultiplied, `src` first scaled by `a` (0..=1).
fn over(dst: &mut u32, src: u32, a: f32) {
    let s = src.to_le_bytes().map(|c| c as f32 * a);
    let d = dst.to_le_bytes();
    let keep = 1.0 - s[3] / 255.0;
    *dst = u32::from_le_bytes(std::array::from_fn(|i| (s[i] + d[i] as f32 * keep + 0.5) as u8));
}

fn round_rect(px: &mut [u32], w: i32, h: i32, (x, y, rw, rh): (f32, f32, f32, f32), r: f32, color: u32, a: f32) {
    let src = {
        let c = color.to_le_bytes();
        u32::from_le_bytes([c[0], c[1], c[2], 255])
    };
    for py in (y.floor() as i32).max(0)..((y + rh).ceil() as i32).min(h) {
        for qx in (x.floor() as i32).max(0)..((x + rw).ceil() as i32).min(w) {
            // Distance to the rounded edge gives one pixel of smoothing.
            let dx = (qx as f32 + 0.5 - (x + rw / 2.0)).abs() - (rw / 2.0 - r);
            let dy = (py as f32 + 0.5 - (y + rh / 2.0)).abs() - (rh / 2.0 - r);
            let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            let cover = (0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                over(&mut px[(py * w + qx) as usize], src, a * cover);
            }
        }
    }
}

fn blit(px: &mut [u32], w: i32, h: i32, p: &Pixels, x: i32, y: i32, a: f32) {
    for sy in 0..p.h as i32 {
        for sx in 0..p.w as i32 {
            let (dx, dy) = (x + sx, y + sy);
            if (0..w).contains(&dx) && (0..h).contains(&dy) {
                let i = ((sy * p.w as i32 + sx) * 4) as usize;
                let s = u32::from_le_bytes([p.data[i], p.data[i + 1], p.data[i + 2], p.data[i + 3]]);
                over(&mut px[(dy * w + dx) as usize], s, a);
            }
        }
    }
}

/// One button as it should look right now.
pub struct Look<'a> {
    pub x: f32,
    pub glow: f32,
    pub pressed: bool,
    pub icon: Option<&'a Pixels>,
    pub more: bool,
}

pub fn paint(px: &mut [u32], w: i32, h: i32, scale: f32, light: bool, looks: &[Look]) {
    // Fully transparent pixels let clicks fall through to the taskbar; one step of alpha is invisible but solid.
    px.fill(0x0100_0000);
    let cell = CELL * scale;
    for l in looks {
        let box_h = 40.0 * scale;
        let r = (l.x + 2.0 * scale, (h as f32 - box_h) / 2.0, cell - 4.0 * scale, box_h);
        let (wash, strength) = if light { (0xFFFFFF, 0.75) } else { (0xFFFFFF, 0.09) };
        if l.glow > 0.0 {
            round_rect(px, w, h, r, 4.0 * scale, wash, strength * l.glow * if l.pressed { 0.6 } else { 1.0 });
        }
        let middle = (l.x + cell / 2.0, h as f32 / 2.0);
        if l.more {
            let dot = 3.0 * scale;
            for i in [-1.0, 0.0, 1.0f32] {
                let at = (middle.0 + i * 6.0 * scale - dot / 2.0, middle.1 - dot / 2.0, dot, dot);
                round_rect(px, w, h, at, dot / 2.0, if light { 0x1B1C1F } else { 0xF1F1F3 }, 0.9);
            }
        }
        if let Some(p) = l.icon {
            let at = |c: f32, size: u32| (c - size as f32 / 2.0).round() as i32;
            blit(px, w, h, p, at(middle.0, p.w), at(middle.1, p.h), if l.pressed { 0.75 } else { 1.0 });
        }
    }
}

// ---------------------------------------------------------------- where Start really is

/// The answer of the taskbar's visible (XAML) part, through UI Automation.
#[derive(Clone, Copy, PartialEq)]
struct Probe {
    /// What the "Start" child window claimed at that time.
    claimed: RECT,
    start: RECT,
    /// Right edge of the weather/Widgets button.
    widgets: Option<i32>,
}

struct Prober {
    ask: Sender<(isize, RECT)>,
    answers: Receiver<(isize, Probe)>,
}

/// The "Start" child window moves the moment Start does, but on second monitors it sometimes keeps an old place. So it
/// gives the quick answer and this thread checks it. Asking can take a while, hence not on the strip's thread.
fn prober(host: HWND) -> Prober {
    let (ask, asked) = channel::<(isize, RECT)>();
    let (tell, answers) = channel();
    let host = host.0 as isize;
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(ui) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) else { return };
        if let Ok(limits) = ui.cast::<IUIAutomation2>() {
            let _ = limits.SetConnectionTimeout(1000);
            let _ = limits.SetTransactionTimeout(1000);
        }
        let find = |bar: &IUIAutomationElement, id: &str| {
            let is = ui.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id)).ok()?;
            bar.FindFirst(TreeScope_Descendants, &is).ok()
        };
        let place = |e: &IUIAutomationElement| e.CurrentBoundingRectangle().ok().filter(|r| r.right > r.left);
        // Searching the taskbar's tree is the expensive part, so what was found is kept until it stops answering.
        let mut known: HashMap<isize, (IUIAutomationElement, Option<IUIAutomationElement>)> = HashMap::new();
        while let Ok((tray, claimed)) = asked.recv() {
            if !known.get(&tray).is_some_and(|(start, _)| place(start).is_some()) {
                known.remove(&tray);
                let Ok(bar) = ui.ElementFromHandle(HWND(tray as _)) else { continue };
                let Some(start) = find(&bar, "StartButton") else { continue };
                known.insert(tray, (start, find(&bar, "WidgetsButton")));
            }
            let (start, widgets) = &known[&tray];
            let Some(start) = place(start) else { continue };
            let widgets = widgets.as_ref().and_then(place).map(|r| r.right);
            if tell.send((tray, Probe { claimed, start, widgets })).is_err() {
                return;
            }
            let _ = PostMessageW(Some(HWND(host as _)), WM_PROBED, WPARAM(0), LPARAM(0));
        }
    });
    Prober { ask, answers }
}

/// The place of Start to use: a check that still fits the claim, else the claim. `None` while it cannot be known.
fn believe(claimed: RECT, probe: Option<Probe>, tray_left: i32, centred: bool) -> Option<RECT> {
    match probe {
        Some(p) if p.claimed == claimed => Some(p.start),
        // A centred Start at the very edge is the stale value; keep the last known place until the check is back.
        _ if centred && claimed.left <= tray_left => probe.map(|p| p.start),
        _ => Some(claimed),
    }
}

// ---------------------------------------------------------------- the thread

const TIMER_SCAN: usize = 1;
const TIMER_WAIT: usize = 2;
const TIMER_PROBE: usize = 3;

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Group(usize),
    More,
}

struct Press {
    hit: Hit,
    x: i32,
    dragging: bool,
}

struct Bar {
    tray: HWND,
    start: HWND,
    hwnd: HWND,
    tips: HWND,
    scale: f32,
    /// Left edge inside the taskbar: shown now, and where it is going.
    x: f32,
    to: f32,
    /// What fits: groups, and a "more" button.
    shown: usize,
    more: bool,
    size: (i32, i32),
    canvas: Option<Canvas>,
    hover: Option<Hit>,
    press: Option<Press>,
    pointer: i32,
    /// Smoothed position (in cells) and highlight of each button, by group id.
    glide: HashMap<String, (f32, f32)>,
    dirty: bool,
    drag_over: Option<(usize, Instant)>,
    probe: Option<Probe>,
    _drop: Option<windows::Win32::System::Ole::IDropTarget>,
}

struct State {
    shared: Arc<Mutex<Shared>>,
    send: Sender<StripEv>,
    notify: Box<dyn Fn()>,
    host: HWND,
    bars: Vec<Bar>,
    hooks: Vec<HWINEVENTHOOK>,
    last: Option<Instant>,
    tries: u32,
    prober: Prober,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Skips the call when the state is already in use further up the stack; a later event then catches up.
fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}

fn run(shared: Arc<Mutex<Shared>>, send: Sender<StripEv>, notify: Box<dyn Fn()>, ready: Sender<isize>) {
    unsafe {
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        for (name, proc) in [(HOST, host_proc as unsafe extern "system" fn(_, _, _, _) -> _), (BAR, bar_proc)] {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, hCursor: cursor, lpszClassName: name, ..Default::default() });
        }
        let host = CreateWindowExW(WS_EX_TOOLWINDOW, HOST, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None).unwrap_or_default();
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX { dwSize: 8, dwICC: ICC_BAR_CLASSES });
        STATE.set(Some(State { shared, send, notify, host, bars: vec![], hooks: vec![], last: None, tries: 0, prober: prober(host) }));
        let _ = ready.send(host.0 as isize);
        with(|s| s.scan());
        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0).unwrap_or_default();
        let frame = frame_time();
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).into() {
                if msg.message == WM_QUIT {
                    return;
                }
                DispatchMessageW(&msg);
            }
            if with(|s| s.step()).unwrap_or(false) {
                // Waits for the next frame without blocking: input still gets through at once.
                let _ = SetWaitableTimer(timer, &-(frame.as_nanos() as i64 / 100), 0, None, None, false);
                MsgWaitForMultipleObjectsEx(Some(&[timer]), 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            } else {
                MsgWaitForMultipleObjectsEx(None, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
    }
}

fn frame_time() -> Duration {
    let mut t = DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    let _ = unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut t) };
    let (n, d) = (t.rateRefresh.uiNumerator, t.rateRefresh.uiDenominator.max(1));
    Duration::from_secs_f64(1.0 / (n as f64 / d as f64).clamp(30.0, 500.0))
}

fn child(parent: HWND, class: PCWSTR) -> Option<HWND> {
    unsafe { FindWindowExW(Some(parent), None, class, None) }.ok().filter(|h| !h.is_invalid())
}

fn rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r) }.ok().map(|_| r)
}

fn advanced(name: PCWSTR) -> Option<u32> {
    shell::reg_dword(w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"), name)
}

fn point(l: LPARAM) -> (i32, i32) {
    (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}

impl State {
    fn emit(&self, e: StripEv) {
        let _ = self.send.send(e);
        (self.notify)();
    }

    fn bar(&mut self, h: HWND) -> Option<usize> {
        self.bars.iter().position(|b| b.hwnd == h)
    }

    /// Puts a strip into every taskbar and forgets those that are gone.
    fn scan(&mut self) {
        unsafe {
            let mut trays = vec![];
            for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
                let mut h = HWND::default();
                while let Ok(next) = FindWindowExW(None, Some(h), class, None) {
                    trays.push(next);
                    h = next;
                }
            }
            let same = trays.len() == self.bars.len()
                && self.bars.iter().all(|b| IsWindow(Some(b.hwnd)).as_bool() && trays.contains(&b.tray));
            if !same {
                for h in self.hooks.drain(..) {
                    let _ = UnhookWinEvent(h);
                }
                for b in std::mem::take(&mut self.bars) {
                    b.close();
                }
                let mut threads = vec![];
                for tray in &trays {
                    let Some(bar) = Bar::attach(*tray) else { continue };
                    self.bars.push(bar);
                    let mut pid = 0;
                    let tid = GetWindowThreadProcessId(*tray, Some(&mut pid));
                    if !threads.contains(&tid) {
                        threads.push(tid);
                        for ev in [EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_REORDER] {
                            self.hooks.push(SetWinEventHook(ev, ev, None, Some(moved), pid, tid, WINEVENT_OUTOFCONTEXT));
                        }
                    }
                }
            }
            // A taskbar that is just being built has no Start button yet.
            if self.bars.len() < trays.len() && self.tries < 40 {
                self.tries += 1;
                SetTimer(Some(self.host), TIMER_SCAN, 500, None);
            } else {
                self.tries = 0;
                let _ = KillTimer(Some(self.host), TIMER_SCAN);
            }
        }
        self.place();
        self.check(100);
    }

    /// Verifies the places once things have settled.
    fn check(&self, ms: u32) {
        unsafe { SetTimer(Some(self.host), TIMER_PROBE, ms, None) };
    }

    fn ask(&self) {
        let _ = unsafe { KillTimer(Some(self.host), TIMER_PROBE) };
        for b in &self.bars {
            if let Some(claimed) = rect(b.start) {
                let _ = self.prober.ask.send((b.tray.0 as isize, claimed));
            }
        }
    }

    fn answered(&mut self) {
        while let Ok((tray, p)) = self.prober.answers.try_recv() {
            if let Some(b) = self.bars.iter_mut().find(|b| b.tray.0 as isize == tray) {
                b.probe = Some(p);
            }
        }
        // Where the child window is wrong it will not report the next move either: look again now and then, only there.
        if self.bars.iter().any(|b| b.probe.is_some_and(|p| (p.start.left - p.claimed.left).abs() > 2)) {
            self.check(10_000);
        }
        self.place();
    }

    /// Computes where each strip belongs.
    fn place(&mut self) {
        let (n, animate) = {
            let s = self.shared.lock().unwrap();
            (s.buttons.len(), s.animate)
        };
        for b in &mut self.bars {
            b.place(n, animate);
        }
    }

    /// One animation frame. True while something still moves.
    fn step(&mut self) -> bool {
        let now = Instant::now();
        let dt = self.last.map_or(0.006, |t| (now - t).as_secs_f32().min(0.05));
        let shared = self.shared.lock().unwrap();
        let mut moving = false;
        for b in &mut self.bars {
            moving |= b.step(&shared, dt);
        }
        self.last = moving.then_some(now);
        moving
    }

    fn mouse(&mut self, h: HWND, m: u32, x: i32) {
        let Some(i) = self.bar(h) else { return };
        let (ids, count): (Vec<String>, usize) = {
            let s = self.shared.lock().unwrap();
            (s.buttons.iter().map(|b| b.id.clone()).collect(), s.buttons.len())
        };
        let b = &mut self.bars[i];
        if b.shown > count {
            return;
        }
        b.pointer = x;
        let hit = b.hit(x);
        let mut out = None;
        match m {
            WM_MOUSEMOVE => {
                // Tests send moves without a real pointer, which Windows would report as gone at once.
                let simulated = cfg!(debug_assertions) && std::env::var_os("BARSTACK_TEST").is_some();
                if b.hover.is_none() && !simulated {
                    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                    let _ = unsafe { TrackMouseEvent(&mut t) };
                }
                if let Some(p) = &mut b.press {
                    if matches!(p.hit, Hit::Group(_)) && (x - p.x).abs() > (DRAG_START as f32 * b.scale) as i32 {
                        p.dragging = true;
                    }
                } else if hit != b.hover {
                    out = Some(StripEv::Hover(match hit {
                        Some(Hit::Group(g)) => Some((ids[g].clone(), b.middle(g))),
                        _ => None,
                    }));
                }
                b.hover = hit;
            }
            WM_MOUSELEAVE => {
                b.hover = None;
                out = Some(StripEv::Hover(None));
            }
            WM_LBUTTONDOWN => {
                b.press = hit.map(|hit| Press { hit, x, dragging: false });
                unsafe {
                    SetCapture(h);
                    SendMessageW(b.tips, TTM_POP, None, None);
                }
            }
            WM_LBUTTONUP => {
                let press = b.press.take();
                let _ = unsafe { ReleaseCapture() };
                match press {
                    Some(Press { hit: Hit::Group(from), dragging: true, .. }) => {
                        let to = b.slot(x);
                        if to != from {
                            let mut s = self.shared.lock().unwrap();
                            let moved = s.buttons.remove(from);
                            s.buttons.insert(to, moved);
                            out = Some(StripEv::Move(ids[from].clone(), to));
                        }
                    }
                    Some(p) if Some(p.hit) == hit => {
                        out = Some(match p.hit {
                            Hit::Group(g) => StripEv::Click(ids[g].clone(), b.middle(g)),
                            Hit::More => StripEv::More(ids[b.shown..].to_vec(), b.middle(b.shown)),
                        });
                    }
                    _ => {}
                }
            }
            WM_RBUTTONUP => {
                if let Some(Hit::Group(g)) = hit {
                    out = Some(StripEv::Menu(ids[g].clone(), b.middle(g)));
                }
            }
            WM_CAPTURECHANGED => b.press = None,
            _ => {}
        }
        self.bars[i].dirty = true;
        if let Some(e) = out {
            self.emit(e);
        }
    }

    fn dragged(&mut self, h: HWND, e: drop::DropEv) {
        let Some(i) = self.bar(h) else { return };
        let ids: Vec<String> = self.shared.lock().unwrap().buttons.iter().map(|b| b.id.clone()).collect();
        let b = &mut self.bars[i];
        let over = |b: &Bar, at: POINT| {
            let mut at = at;
            let _ = unsafe { ScreenToClient(b.hwnd, &mut at) };
            match b.hit(at.x) {
                Some(Hit::Group(g)) if g < ids.len() => Some(g),
                _ => None,
            }
        };
        let mut out = None;
        match e {
            drop::DropEv::Over(at) => {
                let g = over(b, at);
                match (g, b.drag_over) {
                    (Some(g), Some((old, since))) if g == old => {
                        if since.elapsed() > DRAG_HOVER {
                            // Reported once per stay.
                            b.drag_over = Some((g, Instant::now() + Duration::from_secs(3600)));
                            out = Some(StripEv::DragOver(ids[g].clone(), b.middle(g)));
                        }
                    }
                    (Some(g), _) => b.drag_over = Some((g, Instant::now())),
                    (None, _) => b.drag_over = None,
                }
                b.hover = g.map(Hit::Group);
            }
            drop::DropEv::Leave => (b.hover, b.drag_over) = (None, None),
            drop::DropEv::Drop(at, items) => {
                out = over(b, at).map(|g| StripEv::Drop(ids[g].clone(), items));
                (b.hover, b.drag_over) = (None, None);
            }
        }
        b.dirty = true;
        if let Some(e) = out {
            self.emit(e);
        }
    }
}

impl Bar {
    fn attach(tray: HWND) -> Option<Bar> {
        unsafe {
            let start = child(tray, w!("Start"))?;
            let inst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
            let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY;
            let hwnd = CreateWindowExW(ex, BAR, w!("BarStack"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None).ok()?;
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_CHILD | WS_CLIPSIBLINGS).0 as isize);
            if SetParent(hwnd, Some(tray)).is_err() {
                let _ = DestroyWindow(hwnd);
                return None;
            }
            let style = WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP);
            let tips = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, TOOLTIPS_CLASSW, None, style, 0, 0, 0, 0, None, None, Some(inst), None).unwrap_or_default();
            let _ = SetWindowTheme(tips, w!("DarkMode_Explorer"), None);
            let sink = move |e| {
                with(|s| s.dragged(hwnd, e));
            };
            Some(Bar {
                tray,
                start,
                hwnd,
                tips,
                scale: 1.0,
                x: 0.0,
                to: 0.0,
                shown: 0,
                more: false,
                size: (0, 0),
                canvas: None,
                hover: None,
                press: None,
                pointer: 0,
                glide: HashMap::new(),
                dirty: true,
                drag_over: None,
                probe: None,
                _drop: DropTarget::register(hwnd, Box::new(sink)),
            })
        }
    }

    fn close(self) {
        unsafe {
            let _ = DestroyWindow(self.tips);
            if IsWindow(Some(self.hwnd)).as_bool() {
                let _ = windows::Win32::System::Ole::RevokeDragDrop(self.hwnd);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }

    fn cells(&self) -> usize {
        self.shown + self.more as usize
    }

    fn cell(&self) -> i32 {
        (CELL * self.scale).round() as i32
    }

    fn hit(&self, x: i32) -> Option<Hit> {
        let i = (x >= 0).then(|| (x / self.cell().max(1)) as usize)?;
        if i < self.shown { Some(Hit::Group(i)) } else { (self.more && i == self.shown).then_some(Hit::More) }
    }

    fn slot(&self, x: i32) -> usize {
        ((x.max(0) / self.cell().max(1)) as usize).min(self.shown.saturating_sub(1))
    }

    /// Middle of button `g` on screen.
    fn middle(&self, g: usize) -> POINT {
        let mut p = POINT { x: g as i32 * self.cell() + self.cell() / 2, y: self.size.1 / 2 };
        let _ = unsafe { ClientToScreen(self.hwnd, &mut p) };
        p
    }

    fn place(&mut self, n: usize, animate: bool) {
        let (Some(tray), Some(claimed)) = (rect(self.tray), rect(self.start)) else { return };
        let centred = advanced(w!("TaskbarAl")) != Some(0);
        let start = believe(claimed, self.probe, tray.left, centred).unwrap_or(tray);
        let dpi = unsafe { GetDpiForWindow(self.tray) };
        self.scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let px = |v: f32| (v * self.scale).round() as i32;
        let (width, height) = (tray.right - tray.left, claimed.bottom - claimed.top);
        let (left, right) = if centred {
            let widgets = advanced(w!("TaskbarDa")) != Some(0);
            let measured = self.probe.and_then(|p| p.widgets).map(|x| x - tray.left + px(6.0));
            (measured.unwrap_or(px(if widgets { WIDGETS } else { 4.0 })), start.left - tray.left - px(4.0))
        } else {
            // Icons start at the left edge: sit next to the clock instead.
            let notify = child(self.tray, w!("TrayNotifyWnd")).and_then(rect);
            (width / 2, notify.map_or(0, |r| r.left - tray.left - px(4.0)))
        };
        // A vertical taskbar has no room beside Start.
        let fits = if width > height && height > 0 { arrange(left, right, self.cell(), n) } else { None };
        let was = self.cells();
        let Some((x, shown, more)) = fits else {
            (self.shown, self.more) = (0, false);
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            return;
        };
        (self.shown, self.more) = (shown, more);
        let size = (self.cells() as i32 * self.cell(), height);
        if was == 0 || !animate {
            self.x = x as f32;
        } else if size.0 != self.size.0 {
            // The right edge stays next to Start while buttons come and go.
            self.x += (self.size.0 - size.0) as f32;
        }
        self.to = x as f32;
        self.dirty = true;
        if size != self.size || self.canvas.is_none() {
            self.size = size;
            self.canvas = Canvas::new(size.0, size.1);
        }
        self.put(claimed.top - tray.top);
    }

    /// Always on top of the taskbar's own XAML layer, which covers the whole bar and comes back above us otherwise.
    fn put(&self, y: i32) {
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOP), self.x.round() as i32, y, self.size.0, self.size.1, flags) };
    }

    fn step(&mut self, shared: &Shared, dt: f32) -> bool {
        if self.cells() == 0 || !self.dirty || self.shown > shared.buttons.len() {
            return false;
        }
        let ease = |rate: f32| if shared.animate { 1.0 - (-dt * rate).exp() } else { 1.0 };
        let mut moving = false;
        if self.x != self.to {
            let old = self.x.round();
            self.x += (self.to - self.x) * ease(16.0);
            if (self.to - self.x).abs() < 0.5 {
                self.x = self.to;
            } else {
                moving = true;
            }
            if self.x.round() != old {
                let _ = unsafe { SetWindowPos(self.hwnd, None, self.x.round() as i32, self.y(), 0, 0, SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE) };
            }
        }
        let cell = self.cell() as f32;
        let drag = self.press.as_ref().filter(|p| p.dragging).and_then(|p| match p.hit {
            Hit::Group(g) => Some((g, p.x)),
            Hit::More => None,
        });
        let target = drag.map(|_| self.slot(self.pointer));
        let mut glide = HashMap::new();
        let mut looks = vec![];
        let mut lifted = None;
        for (i, b) in shared.buttons[..self.shown].iter().enumerate() {
            let lit = match (&self.press, self.hover) {
                (Some(p), _) => p.hit == Hit::Group(i),
                (None, h) => h == Some(Hit::Group(i)),
            } || shared.open.as_ref() == Some(&b.id);
            // While one button is dragged the others make room for it.
            let place = match (drag, target) {
                (Some((from, _)), Some(to)) if i != from => {
                    let without = if i > from { i - 1 } else { i };
                    if without >= to { without + 1 } else { without }
                }
                _ => i,
            } as f32;
            let (mut x, mut glow) = self.glide.get(&b.id).copied().unwrap_or((place, 0.0));
            if let Some((from, down)) = drag.filter(|d| d.0 == i) {
                x = (from as f32 + (self.pointer - down) as f32 / cell).clamp(0.0, (self.shown - 1) as f32);
            } else {
                x += (place - x) * ease(20.0);
                if (place - x).abs() < 0.01 { x = place } else { moving = true }
            }
            let to = lit as u8 as f32;
            glow += (to - glow) * ease(22.0);
            if (to - glow).abs() < 0.02 { glow = to } else { moving = true }
            glide.insert(b.id.clone(), (x, glow));
            let size = (ICON * self.scale).round() as u32;
            let icon = b.icons.get(&size).or_else(|| b.icons.values().next()).map(|p| &**p);
            let look = Look { x: x * cell, glow, pressed: drag.is_none() && self.press.is_some() && lit, icon, more: false };
            if drag.is_some_and(|d| d.0 == i) { lifted = Some(look) } else { looks.push(look) }
        }
        looks.extend(lifted);
        if self.more {
            let glow = (self.hover == Some(Hit::More)) as u8 as f32;
            looks.push(Look { x: self.shown as f32 * cell, glow, pressed: false, icon: None, more: true });
        }
        self.glide = glide;
        let (w, h) = self.size;
        if let Some(c) = &mut self.canvas {
            paint(c.pixels(), w, h, self.scale, shared.light, &looks);
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
            let size = SIZE { cx: w, cy: h };
            let _ = unsafe { UpdateLayeredWindow(self.hwnd, None, None, Some(&size), Some(c.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA) };
        }
        self.dirty = moving;
        moving
    }

    fn y(&self) -> i32 {
        match (rect(self.tray), rect(self.start)) {
            (Some(t), Some(s)) => s.top - t.top,
            _ => 0,
        }
    }

    /// Names on hover, like the taskbar's own buttons.
    fn label(&self, buttons: &[Button]) {
        let tool = |id: usize| TTTOOLINFOW { cbSize: size_of::<TTTOOLINFOW>() as u32, uFlags: TTF_SUBCLASS, hwnd: self.hwnd, uId: id, ..Default::default() };
        unsafe {
            for id in 0..64 {
                SendMessageW(self.tips, TTM_DELTOOLW, None, Some(LPARAM(&tool(id) as *const _ as isize)));
            }
            for (id, b) in buttons.iter().take(self.shown).enumerate() {
                let mut text: Vec<u16> = b.name.encode_utf16().chain([0]).collect();
                let left = id as i32 * self.cell();
                let mut t = tool(id);
                t.rect = RECT { left, top: 0, right: left + self.cell(), bottom: self.size.1 };
                t.lpszText = PWSTR(text.as_mut_ptr());
                SendMessageW(self.tips, TTM_ADDTOOLW, None, Some(LPARAM(&t as *const _ as isize)));
            }
        }
    }
}

/// Explorer moved something on the taskbar.
unsafe extern "system" fn moved(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, _: i32, _: u32, _: u32) {
    with(|s| {
        let ours = match event {
            EVENT_OBJECT_LOCATIONCHANGE => object == OBJID_WINDOW.0 && s.bars.iter().any(|b| b.start == h || b.tray == h),
            // Only when something else is above us now, or our own move would call us forever.
            _ => s.bars.iter().any(|b| b.tray == h && b.cells() > 0 && unsafe { GetWindow(b.tray, GW_CHILD) }.is_ok_and(|top| top != b.hwnd)),
        };
        if ours {
            s.place();
            s.check(250);
        }
    });
}

unsafe extern "system" fn host_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_UPDATE => {
                with(|s| {
                    s.place();
                    let shared = s.shared.clone();
                    let buttons = &shared.lock().unwrap().buttons;
                    s.bars.iter().for_each(|b| b.label(buttons));
                });
            }
            WM_TIMER if w.0 == TIMER_SCAN => {
                with(|s| s.scan());
            }
            WM_TIMER if w.0 == TIMER_PROBE => {
                with(|s| s.ask());
            }
            WM_PROBED => {
                with(|s| s.answered());
            }
            WM_TIMER if w.0 == TIMER_WAIT => {
                let _ = KillTimer(Some(h), TIMER_WAIT);
                with(|s| s.scan());
            }
            // Explorer rebuilds taskbars some time after the monitors changed.
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                SetTimer(Some(h), TIMER_WAIT, 800, None);
            }
            _ if m == RegisterWindowMessageW(w!("TaskbarCreated")) => {
                with(|s| {
                    s.tries = 0;
                    s.scan();
                });
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

unsafe extern "system" fn bar_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP | WM_CAPTURECHANGED => {
                let x = if matches!(m, WM_MOUSELEAVE | WM_CAPTURECHANGED) { 0 } else { point(l).0 };
                with(|s| s.mouse(h, m, x));
                LRESULT(0)
            }
            // Otherwise Explorer activates the taskbar and swallows the click.
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            // Answered at once: tools that inspect the taskbar send these, and a slow answer freezes it for everyone.
            WM_GETOBJECT | WM_WINDOWPOSCHANGING | WM_NCCALCSIZE | WM_IME_SETCONTEXT | WM_IME_NOTIFY => LRESULT(0),
            WM_ERASEBKGND => LRESULT(1),
            WM_DESTROY => {
                // Explorer went away and took us with it. TaskbarCreated follows; this is the safety net.
                if let Some(host) = with(|s| s.bars.iter().any(|b| b.hwnd == h).then_some(s.host)).flatten() {
                    SetTimer(Some(host), TIMER_WAIT, 1500, None);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_end_at_start_and_never_cross_the_left_limit() {
        assert_eq!(arrange(164, 812, 44, 5), Some((592, 5, false)));
        assert_eq!(arrange(164, 164 + 5 * 44, 44, 5), Some((164, 5, false)));
        // One pixel short: four cells, the last one is "more".
        assert_eq!(arrange(164, 163 + 5 * 44, 44, 5), Some((207, 3, true)));
        assert_eq!(arrange(164, 210, 44, 5), Some((166, 0, true)));
        assert_eq!(arrange(164, 200, 44, 5), None);
        assert_eq!(arrange(164, 100, 44, 5), None);
        assert_eq!(arrange(0, 1000, 44, 0), None);
    }

    #[test]
    fn a_stale_start_window_is_corrected_and_a_fresh_one_trusted() {
        let r = |left| RECT { left, top: 0, right: left + 45, bottom: 48 };
        let probe = |claimed, start| Some(Probe { claimed: r(claimed), start: r(start), widgets: None });
        // Second monitor starting at 2560: the window claims the edge, Start is really at 2794.
        assert_eq!(believe(r(2560), None, 2560, true), None);
        assert_eq!(believe(r(2560), probe(2560, 2794), 2560, true), Some(r(2794)));
        // It just jumped to the edge; the check is on its way.
        assert_eq!(believe(r(2560), probe(2816, 2816), 2560, true), Some(r(2816)));
        // Start moved and the window says so: follow at once.
        assert_eq!(believe(r(2772), probe(2794, 2794), 2560, true), Some(r(2772)));
        // Left-aligned taskbars do have Start at the edge.
        assert_eq!(believe(r(2560), None, 2560, false), Some(r(2560)));
    }

    #[test]
    fn painting_stays_solid_to_clicks_and_inside_the_buffer() {
        let icon = Pixels { w: 24, h: 24, data: [10, 20, 30, 255].repeat(576) };
        let look = |x| Look { x, glow: 1.0, pressed: false, icon: Some(&icon), more: false };
        let mut px = vec![0u32; 88 * 48];
        // The second one hangs over the edge, as during a drag.
        paint(&mut px, 88, 48, 1.0, false, &[look(0.0), look(70.0)]);
        assert!(px.iter().all(|p| p >> 24 > 0));
        assert_eq!(px[24 * 88 + 22], 0xFF1E140A);
        assert_eq!(px[0], 0x0100_0000);
    }
}
