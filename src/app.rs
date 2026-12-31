//! The resident app: popup, manager window, and what the buttons on the taskbar (strip.rs) ask for. One thread; window procedures only queue events, and the
//! main loop handles them, so no handler ever runs inside another.
use crate::{
    Res, apps,
    drop::{DropEv, DropTarget, Dropped},
    gfx::{Gfx, R, Surface},
    icons::Pixels,
    running, shell,
    store::{self, Config, Group, Item},
    strip::{self, Button, Strip, StripEv},
    view::{self, Glide, Hit, ICON, Layout, MARGIN, Mode, Scene, Theme},
    worker::{self, Job, Loaded},
};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc::{Receiver, Sender}},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Direct2D::ID2D1Bitmap1, Direct3D::D3D_DRIVER_TYPE_WARP, Dwm::*, Gdi::*},
        System::{Com::*, DataExchange::COPYDATASTRUCT, LibraryLoader::*, Threading::*},
        UI::{
            Controls::{EM_SETSEL, WM_MOUSELEAVE},
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::{Common::COMDLG_FILTERSPEC, *},
            WindowsAndMessaging::*,
        },
    },
    core::*,
};

const HOST: PCWSTR = w!("BarStackHost");
const PANE: PCWSTR = w!("BarStackPane");
const EDITOR: PCWSTR = w!("BarStackEditor");
const WM_LOADED: u32 = WM_APP + 1;
const WM_CHANGED: u32 = WM_APP + 2;
const WM_STRIP: u32 = WM_APP + 3;
const WM_SCANNED: u32 = WM_APP + 4;
const TIMER_HIDE: usize = 1;
const TIMER_REST: usize = 2;
const TIMER_HOVER: usize = 3;
const TIMER_LEAVE: usize = 4;
const HOVER_MS: u32 = 250;
const OPEN_SECS: f64 = 0.18;
const CLOSE_SECS: f64 = 0.09;
const SLIDE: f32 = 12.0;
/// A click on the taskbar button first takes focus from the popup, which closes it. The same click must not reopen it.
const REOPEN_GUARD: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Start,
    Open(String),
    Manage,
    Quit,
    /// One item, as if clicked.
    Launch(String),
    /// Every item of a group that is not running yet.
    LaunchAll(String),
}

#[derive(Debug)]
enum Ev {
    Run(Command),
    Strip,
    Scanned,
    Loaded,
    Changed,
    Theme,
    Move(HWND, i32, i32),
    Leave(HWND),
    Down(HWND, i32, i32),
    Up(HWND, i32, i32),
    Middle(HWND, i32, i32),
    Double(HWND, i32, i32),
    Menu(HWND, i32, i32),
    Wheel(HWND, i32),
    Key(HWND, u16),
    Inactive(HWND),
    CaptureLost(HWND),
    Paint(HWND),
    Dpi(HWND, RECT),
    Close(HWND),
    Drag(HWND, DropEv),
    Active,
    Timer(usize),
    EditDone(bool),
}

thread_local! {
    static QUEUE: RefCell<VecDeque<Ev>> = const { RefCell::new(VecDeque::new()) };
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn push(e: Ev) {
    QUEUE.with_borrow_mut(|q| q.push_back(e));
}

/// Handles queued events unless a handler is already running further up the stack.
fn pump() {
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut()
            && let Some(app) = a.as_mut()
        {
            while let Some(e) = QUEUE.with_borrow_mut(|q| q.pop_front()) {
                app.handle(e);
            }
        }
    });
}

// ---------------------------------------------------------------- talking to a running instance

fn home_title() -> HSTRING {
    HSTRING::from(store::home().as_path())
}

pub fn running() -> Option<HWND> {
    unsafe { FindWindowW(HOST, &home_title()) }.ok()
}

/// False if BarStack is not running.
pub fn send(cmd: &Command) -> bool {
    let Some(host) = running() else { return false };
    let (code, arg) = match cmd {
        Command::Start => return true,
        Command::Open(g) => (1, g.as_str()),
        Command::Manage => (2, ""),
        Command::Quit => (3, ""),
        Command::Launch(i) => (4, i.as_str()),
        Command::LaunchAll(g) => (5, g.as_str()),
    };
    let data = COPYDATASTRUCT { dwData: code, cbData: arg.len() as u32, lpData: arg.as_ptr() as _ };
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(host, Some(&mut pid));
        // The popup may take focus only because the process the user just clicked hands that right over.
        let _ = AllowSetForegroundWindow(pid);
        SendMessageTimeoutW(host, WM_COPYDATA, WPARAM(0), LPARAM(&data as *const _ as isize), SMTO_ABORTIFHUNG, 3000, None).0 != 0
    }
}

// ---------------------------------------------------------------- window procedures

fn point(l: LPARAM) -> (i32, i32) {
    (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}

unsafe extern "system" fn host_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_COPYDATA => {
                let d = &*(l.0 as *const COPYDATASTRUCT);
                let bytes = if d.cbData == 0 { &[] } else { std::slice::from_raw_parts(d.lpData as *const u8, d.cbData as usize) };
                let arg = String::from_utf8_lossy(bytes).into();
                push(Ev::Run(match d.dwData {
                    1 => Command::Open(arg),
                    2 => Command::Manage,
                    3 => Command::Quit,
                    4 => Command::Launch(arg),
                    5 => Command::LaunchAll(arg),
                    _ => return LRESULT(0),
                }));
                // Leaves the message loop's wait even though the message itself was sent, not posted.
                let _ = PostMessageW(Some(h), WM_NULL, WPARAM(0), LPARAM(0));
                return LRESULT(1);
            }
            WM_LOADED => push(Ev::Loaded),
            WM_CHANGED => push(Ev::Changed),
            WM_STRIP => push(Ev::Strip),
            WM_SCANNED => push(Ev::Scanned),
            WM_TIMER => push(Ev::Timer(w.0)),
            WM_SETTINGCHANGE => {
                if l.0 != 0 && PCWSTR(l.0 as _).to_string().is_ok_and(|s| s == "Environment") {
                    shell::refresh_env();
                }
                push(Ev::Theme);
            }
            WM_DISPLAYCHANGE => push(Ev::Changed),
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

unsafe extern "system" fn pane_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let (x, y) = point(l);
        match m {
            WM_MOUSEMOVE => push(Ev::Move(h, x, y)),
            WM_MOUSELEAVE => push(Ev::Leave(h)),
            WM_LBUTTONDOWN => push(Ev::Down(h, x, y)),
            WM_LBUTTONUP => push(Ev::Up(h, x, y)),
            WM_MBUTTONUP => push(Ev::Middle(h, x, y)),
            WM_LBUTTONDBLCLK => push(Ev::Double(h, x, y)),
            WM_RBUTTONUP => push(Ev::Menu(h, x, y)),
            WM_MOUSEWHEEL => push(Ev::Wheel(h, (w.0 >> 16) as i16 as i32)),
            WM_KEYDOWN => push(Ev::Key(h, w.0 as u16)),
            WM_CAPTURECHANGED => push(Ev::CaptureLost(h)),
            WM_CLOSE => push(Ev::Close(h)),
            WM_DPICHANGED => push(Ev::Dpi(h, *(l.0 as *const RECT))),
            WM_ACTIVATE => {
                // Our own menus, dialogs and the name editor do not count as leaving.
                let other = HWND(l.0 as _);
                if w.0 as u16 as u32 == WA_INACTIVE && (other.is_invalid() || GetWindowThreadProcessId(other, None) != GetCurrentThreadId()) {
                    push(Ev::Inactive(h));
                } else if w.0 as u16 as u32 != WA_INACTIVE {
                    push(Ev::Active);
                }
                return DefWindowProcW(h, m, w, l);
            }
            WM_SIZE => {
                // Resizing runs a loop inside Windows, so our main loop does not get to draw.
                push(Ev::Paint(h));
                pump();
            }
            WM_GETMINMAXINFO => {
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 420, y: 320 };
            }
            WM_ERASEBKGND => return LRESULT(1),
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

unsafe extern "system" fn editor_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_COMMAND if (w.0 >> 16) as u32 == EN_KILLFOCUS => push(Ev::EditDone(true)),
            WM_CTLCOLOREDIT | WM_ERASEBKGND => {
                let dc = HDC(w.0 as _);
                let (back, ink) = if is_dark() { (0x1E1C1B, 0xF3F1F1) } else { (0xFFFFFF, 0x1F1C1B) };
                SetBkColor(dc, COLORREF(back));
                SetTextColor(dc, COLORREF(ink));
                SetDCBrushColor(dc, COLORREF(back));
                if m == WM_ERASEBKGND {
                    let mut r = RECT::default();
                    let _ = GetClientRect(h, &mut r);
                    FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
                    return LRESULT(1);
                }
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

// ---------------------------------------------------------------- state

struct Press {
    hit: Hit,
    x: f32,
    y: f32,
}

struct Drag {
    id: String,
    /// Cursor position inside the tile when it was picked up.
    grab: (f32, f32),
    /// Top-left corner of the lifted tile.
    at: (f32, f32),
    slot: (usize, usize),
    /// Groups as they will be if the item is dropped now.
    preview: Config,
}

struct Pane {
    hwnd: HWND,
    mode: Mode,
    group: String,
    surface: Option<Surface>,
    scale: f32,
    scroll: f32,
    hover: Hit,
    press: Option<Press>,
    drag: Option<Drag>,
    focus: Option<usize>,
    glide: HashMap<String, Glide>,
    shown: bool,
    closing: bool,
    dirty: bool,
    opened: Instant,
    /// The group under something dragged in from outside.
    drop: Option<usize>,
    _target: Option<windows::Win32::System::Ole::IDropTarget>,
}

impl Pane {
    fn new(hwnd: HWND, mode: Mode) -> Pane {
        Pane {
            hwnd,
            mode,
            group: String::new(),
            surface: None,
            scale: 1.0,
            scroll: 0.0,
            hover: Hit::None,
            press: None,
            drag: None,
            focus: None,
            glide: HashMap::new(),
            shown: false,
            closing: false,
            dirty: false,
            opened: Instant::now(),
            drop: None,
            _target: DropTarget::register(hwnd, Box::new(move |e| push(Ev::Drag(hwnd, e)))),
        }
    }

    fn groups<'a>(&'a self, cfg: &'a Config) -> &'a [Group] {
        let all = &self.drag.as_ref().map_or(cfg, |d| &d.preview).groups;
        match self.mode {
            Mode::Manager => all,
            Mode::Popup => all.iter().position(|g| g.id == self.group).map_or(&[], |i| &all[i..=i]),
        }
    }

    fn layout(&self, cfg: &Config) -> Layout {
        let counts: Vec<_> = self.groups(cfg).iter().map(|g| g.items.len()).collect();
        view::layout(self.mode, self.client().0 as f32 / self.scale, &counts)
    }

    fn client(&self) -> (u32, u32) {
        let mut r = RECT::default();
        let _ = unsafe { GetClientRect(self.hwnd, &mut r) };
        (r.right as u32, r.bottom as u32)
    }

    fn margin(&self) -> f32 {
        if self.mode == Mode::Popup { MARGIN } else { 0.0 }
    }

    fn view_h(&self) -> f32 {
        self.client().1 as f32 / self.scale - 2.0 * self.margin()
    }

    /// Window pixels to layout units.
    fn at(&self, x: i32, y: i32) -> (f32, f32) {
        (x as f32 / self.scale - self.margin(), y as f32 / self.scale - self.margin() + self.scroll)
    }

    /// Layout rectangle to screen pixels.
    fn screen(&self, r: R) -> RECT {
        let (m, k) = (self.margin(), self.scale);
        let mut p = POINT { x: ((r.x + m) * k) as i32, y: ((r.y + m - self.scroll) * k) as i32 };
        let _ = unsafe { ClientToScreen(self.hwnd, &mut p) };
        RECT { left: p.x, top: p.y, right: p.x + (r.w * k) as i32, bottom: p.y + (r.h * k) as i32 }
    }

    /// Moves tiles toward their places. True while something still moves.
    fn advance(&mut self, cfg: &Config, dt: f32, animate: bool) -> bool {
        let layout = self.layout(cfg);
        let step = if animate { 1.0 - (-dt * 20.0).exp() } else { 1.0 };
        let mut moving = false;
        let mut next = HashMap::new();
        for (s, (g, sec)) in self.groups(cfg).iter().zip(&layout.secs).enumerate() {
            for (i, (item, r)) in g.items.iter().zip(&sec.tiles).enumerate() {
                let lit = self.drag.is_none() && self.hover == Hit::Tile(s, i);
                let mut a = self.glide.get(&item.id).copied().unwrap_or(Glide { x: r.x, y: r.y, glow: 0.0 });
                for (v, to, near) in [(&mut a.x, r.x, 0.2), (&mut a.y, r.y, 0.2), (&mut a.glow, lit as u8 as f32, 0.02)] {
                    *v += (to - *v) * step;
                    if (to - *v).abs() < near {
                        *v = to;
                    } else {
                        moving = true;
                    }
                }
                next.insert(item.id.clone(), a);
            }
        }
        self.glide = next;
        moving
    }

    fn reset_input(&mut self) {
        self.hover = Hit::None;
        self.press = None;
        self.drag = None;
        self.dirty = true;
    }
}

enum Edit {
    Item(String),
    Group(String),
    /// Created only once it has a name, because its permanent id comes from that name.
    NewGroup,
    Url(String),
}

struct Editor {
    hwnd: HWND,
    edit: HWND,
    font: HFONT,
    pane: HWND,
    what: Edit,
}

struct App {
    host: HWND,
    cfg: Config,
    gfx: Option<Gfx>,
    pixels: HashMap<String, Option<Pixels>>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap1>>,
    popup: Pane,
    manager: Option<Pane>,
    strip: Strip,
    taskbar: HashMap<String, HashMap<u32, Arc<Pixels>>>,
    /// Items with an open window, as of the last popup.
    running: HashMap<String, isize>,
    scan: Arc<Mutex<Vec<running::Win>>>,
    /// The button the pointer rests on.
    rest_on: Option<(String, POINT)>,
    /// Opened by hovering or dragging: not active, and closes when the pointer leaves. Counts the checks it was away.
    loose: Option<u32>,
    theme: Theme,
    animate: bool,
    closed: Option<(String, Instant)>,
    editor: Option<Editor>,
    jobs: Sender<Job>,
    loaded: Receiver<Loaded>,
    /// Asked for on the command line; waits until icons are ready so the first popup is complete.
    pending: Option<Command>,
    last_tick: Option<Instant>,
    /// Where the popup belongs: the click, the free area next to the taskbar, the monitor's scale.
    anchor: (POINT, RECT, f32),
}

pub fn is_dark() -> bool {
    shell::reg_dword(w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"), w!("AppsUseLightTheme")) == Some(0)
}

pub fn theme() -> Theme {
    let abgr = shell::reg_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor")).unwrap_or(0xFFD47800);
    Theme::new(is_dark(), (abgr & 0xFF) << 16 | abgr & 0xFF00 | (abgr >> 16) & 0xFF)
}

/// The user can turn motion off in Windows.
fn animations() -> bool {
    let mut on = BOOL(1);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as _), Default::default()) };
    on.as_bool()
}

/// The scale of every monitor, in dots per inch.
fn scales() -> Vec<u32> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> BOOL {
        let (mut x, mut y) = (96, 96);
        unsafe {
            let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
            (*(all.0 as *mut Vec<u32>)).push(x);
        }
        true.into()
    }
    let mut dpi = vec![];
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut dpi as *mut _ as isize)) };
    dpi.sort();
    dpi.dedup();
    dpi
}

fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None) }.unwrap().into()
}

fn window(class: PCWSTR, title: &HSTRING, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, r: RECT, owner: Option<HWND>) -> Result<HWND> {
    unsafe { CreateWindowExW(ex, class, title, style, r.left, r.top, r.right - r.left, r.bottom - r.top, owner, None, Some(instance()), None) }
}

fn error_box(owner: HWND, text: &str) {
    unsafe { MessageBoxW(Some(owner), &HSTRING::from(text), w!("BarStack"), MB_OK | MB_ICONWARNING) };
}

// ---------------------------------------------------------------- start and main loop

pub fn run(first: Command) -> Res<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mutex = CreateMutexW(None, false, &HSTRING::from(format!("BarStack-{}", store::slug(&store::home().to_string_lossy()))))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Another copy is starting this very moment: hand the command over as soon as it listens.
            for _ in 0..50 {
                if send(&first) {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            return Err("another BarStack is starting but does not answer".into());
        }
        shell::refresh_env();
        shell::init_com();
        dark_menus();
        let arrow = LoadCursorW(None, IDC_ARROW)?;
        let icon = LoadIconW(Some(instance()), PCWSTR(1 as _)).unwrap_or_default(); // from build.rs
        for (name, proc) in [(HOST, host_proc as unsafe extern "system" fn(_, _, _, _) -> _), (PANE, pane_proc), (EDITOR, editor_proc)] {
            RegisterClassW(&WNDCLASSW { style: CS_DBLCLKS, lpfnWndProc: Some(proc), hInstance: instance(), hCursor: arrow, hIcon: icon, lpszClassName: name, ..Default::default() });
        }
        let cfg = store::load()?;
        std::fs::create_dir_all(store::home())?;
        let host = window(HOST, &home_title(), WS_EX_TOOLWINDOW, WS_POPUP, RECT::default(), None)?;
        let popup = window(PANE, &"BarStack".into(), WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP, WS_POPUP, RECT::default(), None)?;
        let to_host = host.0 as isize;
        let (jobs, loaded) = worker::start(move || post(to_host, WM_LOADED));
        watch(to_host);
        let app = App {
            host,
            cfg,
            gfx: None,
            pixels: HashMap::new(),
            bitmaps: HashMap::new(),
            popup: Pane::new(popup, Mode::Popup),
            manager: None,
            strip: Strip::start(move || post(to_host, WM_STRIP)),
            taskbar: HashMap::new(),
            running: HashMap::new(),
            scan: Default::default(),
            rest_on: None,
            loose: None,
            theme: theme(),
            animate: animations(),
            closed: None,
            editor: None,
            jobs,
            loaded,
            pending: Some(first),
            last_tick: None,
            anchor: Default::default(),
        };
        app.request_icons();
        APP.set(Some(app));
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).into() {
                if msg.message == WM_QUIT {
                    APP.set(None);
                    let _ = CloseHandle(mutex);
                    return Ok(());
                }
                if !editor_key(&msg) {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                pump();
            }
            pump();
            // Draws only while something moves; otherwise sleeps until the next message.
            if !APP.with_borrow_mut(|a| a.as_mut().unwrap().tick()) {
                MsgWaitForMultipleObjectsEx(None, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
    }
}

fn post(hwnd: isize, msg: u32) {
    let _ = unsafe { PostMessageW(Some(HWND(hwnd as _)), msg, WPARAM(0), LPARAM(0)) };
}

/// Sleeps in the kernel until the config folder or the taskbar pins change. This is how CLI edits show up at once.
fn watch(host: isize) {
    use windows::Win32::Storage::FileSystem::*;
    std::thread::spawn(move || unsafe {
        let open = |p: PathBuf| FindFirstChangeNotificationW(&HSTRING::from(p.as_path()), false, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE);
        let handles: Vec<HANDLE> = [store::home(), shell::pins_dir()].into_iter().filter_map(|p| open(p).ok()).collect();
        while let Some(h) = handles.get(WaitForMultipleObjects(&handles, false, INFINITE).0 as usize) {
            // One save makes several notifications.
            std::thread::sleep(Duration::from_millis(30));
            if FindNextChangeNotification(*h).is_err() {
                return;
            }
            post(host, WM_CHANGED);
        }
    });
}

/// Dark context menus: exported by uxtheme without a name, the same call File Explorer and Notepad++ use.
fn dark_menus() {
    unsafe {
        let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        if let Some(set) = GetProcAddress(ux, PCSTR(135 as _)) {
            let set: extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            set(1); // follow the system theme
        }
    }
}

/// Enter and Esc in the inline editor.
fn editor_key(m: &MSG) -> bool {
    let vk = VIRTUAL_KEY(m.wParam.0 as u16);
    if m.message != WM_KEYDOWN || (vk != VK_RETURN && vk != VK_ESCAPE) {
        return false;
    }
    let ours = APP.with_borrow(|a| a.as_ref().and_then(|a| a.editor.as_ref()).is_some_and(|e| e.edit == m.hwnd));
    if ours {
        push(Ev::EditDone(vk == VK_RETURN));
    }
    ours
}

impl App {
    /// The pane behind a window, next to the config it shows.
    fn pane(&mut self, h: HWND) -> Option<(&mut Pane, &Config)> {
        let p = if self.popup.hwnd == h { &mut self.popup } else { self.manager.as_mut().filter(|m| m.hwnd == h)? };
        Some((p, &self.cfg))
    }

    fn handle(&mut self, e: Ev) {
        match e {
            Ev::Run(c) => self.command(c),
            Ev::Strip => {
                while let Ok(e) = self.strip.events.try_recv() {
                    self.on_strip(e);
                }
            }
            Ev::Scanned => {
                let wins = std::mem::take(&mut *self.scan.lock().unwrap());
                self.running = running::find(&self.cfg, &wins);
                self.popup.dirty = true;
                if let Some(m) = &mut self.manager {
                    m.dirty = true;
                }
            }
            Ev::Loaded => self.on_loaded(),
            Ev::Changed => {
                // A file that is being edited by hand may be broken for a moment: keep what we have.
                if let Ok(cfg) = store::load() {
                    self.set_config(cfg);
                }
            }
            Ev::Theme => {
                self.theme = theme();
                self.popup.dirty = true;
                if let Some(m) = &mut self.manager {
                    m.dirty = true;
                    dark_title(m.hwnd, self.theme.dark);
                }
                self.animate = animations();
                self.update_strip();
            }
            Ev::Timer(TIMER_HIDE) => self.hide_popup(),
            Ev::Timer(TIMER_REST) => self.rest(),
            Ev::Timer(TIMER_HOVER) => self.hovered(),
            Ev::Timer(TIMER_LEAVE) => self.check_left(),
            Ev::Timer(_) => {}
            Ev::EditDone(ok) => self.finish_edit(ok),
            Ev::Move(h, x, y) => self.mouse_move(h, x, y),
            Ev::Leave(h) => {
                if let Some((p, _)) = self.pane(h) {
                    p.hover = Hit::None;
                    p.dirty = true;
                }
            }
            Ev::Down(h, x, y) => self.mouse_down(h, x, y),
            Ev::Up(h, x, y) => self.mouse_up(h, x, y),
            Ev::Double(h, x, y) => {
                if h == self.popup.hwnd {
                    return self.mouse_down(h, x, y);
                }
                if let Some(item) = self.item_at(h, x, y) {
                    self.start(item, false);
                }
            }
            Ev::Middle(h, x, y) => {
                if let Some(item) = self.item_at(h, x, y) {
                    self.close_popup();
                    self.start(item, true);
                }
            }
            Ev::Menu(h, x, y) => self.context_menu(h, x, y),
            Ev::Wheel(h, delta) => {
                if let Some((p, cfg)) = self.pane(h) {
                    let max = (p.layout(cfg).h - p.view_h()).max(0.0);
                    p.scroll = (p.scroll - delta as f32 / 120.0 * 60.0).clamp(0.0, max);
                    p.dirty = true;
                }
            }
            Ev::Key(h, vk) => self.key(h, VIRTUAL_KEY(vk)),
            Ev::Inactive(h) => {
                if h == self.popup.hwnd {
                    self.close_popup();
                }
            }
            // Clicked: from now on it closes like any other popup.
            Ev::Active => self.keep_open(),
            Ev::CaptureLost(h) => {
                if let Some((p, _)) = self.pane(h)
                    && (p.drag.is_some() || p.press.is_some())
                {
                    p.reset_input();
                }
            }
            Ev::Paint(h) => {
                if let Some((p, _)) = self.pane(h) {
                    p.dirty = true;
                }
                if h != self.popup.hwnd {
                    self.tick();
                }
            }
            Ev::Dpi(h, r) => {
                if h == self.popup.hwnd {
                    return;
                }
                if let Some((p, _)) = self.pane(h) {
                    p.scale = unsafe { GetDpiForWindow(h) } as f32 / 96.0;
                    p.dirty = true;
                    let _ = unsafe { SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
                }
            }
            Ev::Close(h) => {
                if h == self.popup.hwnd {
                    self.close_popup();
                } else if self.manager.take_if(|m| m.hwnd == h).is_some() {
                    unsafe {
                        let _ = windows::Win32::System::Ole::RevokeDragDrop(h);
                        let _ = DestroyWindow(h);
                    }
                    self.rest_later();
                }
            }
            Ev::Drag(h, e) => self.dragged(h, e),
        }
    }

    fn command(&mut self, c: Command) {
        if self.pending.is_some() {
            self.pending = Some(c);
            return;
        }
        match c {
            Command::Start => {}
            Command::Open(g) if self.cfg.group(&g).is_some() => self.open(&g, None, true),
            Command::Open(_) | Command::Manage => self.open_manager(),
            Command::Quit => unsafe { PostQuitMessage(0) },
            Command::Launch(id) => {
                if let Some(item) = self.cfg.item(&id).cloned() {
                    self.running = running::find(&self.cfg, &running::windows());
                    self.start(item, false);
                }
            }
            Command::LaunchAll(id) => self.launch_all(&id),
        }
    }

    /// Switches to the item's window, or starts it. `new` always starts another one.
    fn start(&mut self, item: Item, new: bool) {
        let open = self.running.get(&item.id).copied().filter(|_| !new);
        if !open.is_some_and(|h| running::focus(HWND(h as _))) {
            shell::launch(item, false);
        }
    }

    fn launch_all(&mut self, group: &str) {
        self.close_popup();
        self.running = running::find(&self.cfg, &running::windows());
        let items = self.cfg.group(group).map(|g| g.items.clone()).unwrap_or_default();
        items.into_iter().filter(|i| !self.running.contains_key(&i.id)).for_each(|i| shell::launch(i, false));
    }

    // ------------------------------------------------------------ the buttons on the taskbar

    fn update_strip(&self) {
        let button = |g: &Group| Some(Button { id: g.id.clone(), name: g.name.clone(), icons: self.taskbar.get(&g.id)?.clone() });
        let buttons = self.cfg.groups.iter().filter_map(button).collect();
        let open = (self.popup.shown && !self.popup.closing).then(|| self.popup.group.clone());
        let light = shell::reg_dword(w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"), w!("SystemUsesLightTheme")) == Some(1);
        let animate = self.animate;
        self.strip.update(|s| *s = strip::Shared { buttons, open, light, animate });
    }

    fn on_strip(&mut self, e: StripEv) {
        match e {
            StripEv::Click(g, at) => self.open(&g, Some(at), true),
            StripEv::More(hidden, at) => {
                let mut m = Menu::new();
                for (i, g) in hidden.iter().enumerate() {
                    m.item(i + 1, self.cfg.group(g).map_or(g.as_str(), |g| &g.name));
                }
                let _ = unsafe { SetForegroundWindow(self.host) };
                if let Some(g) = m.show(self.host).checked_sub(1).and_then(|i| hidden.get(i)) {
                    self.open(g, Some(at), true);
                }
            }
            StripEv::Move(g, at) => drop(self.edit(self.host, |c| c.move_group(&g, at))),
            StripEv::Drop(g, items) => self.add_dropped(self.host, &g, items),
            StripEv::DragOver(g, at) => {
                if !self.popup.shown || self.popup.closing || self.popup.group != g {
                    self.open(&g, Some(at), false);
                }
            }
            StripEv::Hover(on) => {
                self.rest_on = on.filter(|_| self.cfg.hover);
                unsafe {
                    let _ = KillTimer(Some(self.host), TIMER_HOVER);
                    if self.rest_on.is_some() {
                        // Once a popup is open, its neighbours follow the pointer at once.
                        SetTimer(Some(self.host), TIMER_HOVER, if self.loose.is_some() { 30 } else { HOVER_MS }, None);
                    }
                }
            }
            StripEv::Menu(g, _) => self.strip_menu(&g),
        }
    }

    fn hovered(&mut self) {
        let _ = unsafe { KillTimer(Some(self.host), TIMER_HOVER) };
        if let Some((g, at)) = self.rest_on.take()
            && !(self.popup.shown && !self.popup.closing && (self.popup.group == g || self.loose.is_none()))
        {
            self.open(&g, Some(at), false);
        }
    }

    fn keep_open(&mut self) {
        self.loose = None;
        let _ = unsafe { KillTimer(Some(self.host), TIMER_LEAVE) };
    }

    /// Runs only while a popup that was opened by hovering is on screen.
    fn check_left(&mut self) {
        let Some(away) = self.loose else { return self.keep_open() };
        let (mut at, mut r) = (POINT::default(), RECT::default());
        unsafe {
            let _ = GetCursorPos(&mut at);
            let _ = GetWindowRect(self.popup.hwnd, &mut r);
        }
        let button = self.anchor.0;
        let half = (24.0 * self.anchor.2) as i32;
        let near = (at.x - button.x).abs() <= half && (at.y - button.y).abs() <= half;
        if near || (r.left..r.right).contains(&at.x) && (r.top..r.bottom).contains(&at.y) {
            self.loose = Some(0);
        } else if away < 4 {
            self.loose = Some(away + 1);
        } else {
            self.keep_open();
            self.close_popup();
        }
    }

    fn strip_menu(&mut self, group: &str) {
        self.close_popup();
        let mut m = Menu::new();
        m.item(1, "Mở tất cả").line().item(2, "Sắp xếp các cụm…").check(3, "Rê chuột là mở", self.cfg.hover).line().item(4, "Thoát BarStack");
        // A menu closes on an outside click only if its owner is in front.
        let _ = unsafe { SetForegroundWindow(self.host) };
        match m.show(self.host) {
            1 => self.launch_all(group),
            2 => self.open_manager(),
            3 => drop(self.edit(self.host, |c| Ok(c.hover ^= true))),
            4 => unsafe { PostQuitMessage(0) },
            _ => {}
        }
    }

    // ------------------------------------------------------------ config, icons, taskbar buttons

    fn request_icons(&self) {
        let dpi = scales();
        let size = |base: f32, d: u32| (base * d as f32 / 96.0).round() as u32;
        let px = size(ICON, dpi.last().copied().unwrap_or(96));
        let strip_px = dpi.iter().map(|d| size(strip::ICON, *d)).collect();
        let _ = self.jobs.send(Job { groups: self.cfg.groups.clone(), px, strip_px });
    }

    fn set_config(&mut self, cfg: Config) {
        if cfg != self.cfg {
            self.cfg = cfg;
            if self.popup.shown && !self.popup.closing {
                if self.cfg.group(&self.popup.group).is_none() {
                    self.close_popup();
                } else {
                    self.popup.reset_input();
                    self.place_popup();
                }
            }
            if let Some(m) = &mut self.manager {
                m.reset_input();
                let max = (m.layout(&self.cfg).h - m.view_h()).max(0.0);
                m.scroll = m.scroll.min(max);
            }
        }
        self.update_strip();
        self.request_icons();
    }

    /// Every change made in the UI goes through here.
    fn edit<T>(&mut self, owner: HWND, change: impl FnOnce(&mut Config) -> Res<T>) -> Option<T> {
        let mut after = None;
        let done = store::update(|c| {
            let v = change(c)?;
            after = Some(c.clone());
            Ok(v)
        });
        match done {
            Ok(v) => {
                self.set_config(after.unwrap());
                Some(v)
            }
            Err(e) => {
                error_box(owner, &e.to_string());
                None
            }
        }
    }

    fn on_loaded(&mut self) {
        while let Ok(mut l) = self.loaded.try_recv() {
            for (k, v) in std::mem::take(&mut l.icons) {
                self.bitmaps.remove(&k);
                self.pixels.insert(k, v);
            }
            self.taskbar = l.taskbar;
        }
        self.update_strip();
        self.popup.dirty = true;
        if let Some(m) = &mut self.manager {
            m.dirty = true;
        }
        if let Some(c) = self.pending.take() {
            self.command(c);
        }
        self.rest_later();
    }

    // ------------------------------------------------------------ drawing

    /// Makes sure the device exists and every loaded icon is on it.
    ///
    /// Software rendering on purpose: a popup this small draws as fast on the CPU (about 1 ms a frame), while a
    /// hardware device costs 300+ ms to create and 45 MB more memory (`dev bench` compares them).
    fn upload(&mut self) {
        if self.gfx.is_none() {
            self.gfx = Gfx::new(D3D_DRIVER_TYPE_WARP).ok();
        }
        let Some(gfx) = &self.gfx else { return };
        for (k, p) in &self.pixels {
            if !self.bitmaps.contains_key(k) {
                self.bitmaps.insert(k.clone(), p.as_ref().and_then(|p| gfx.bitmap(p).ok()));
            }
        }
    }

    /// True while an animation needs the next frame.
    fn tick(&mut self) -> bool {
        let now = Instant::now();
        let dt = self.last_tick.map_or(1.0 / 144.0, |t| (now - t).as_secs_f32().min(0.05));
        let mut busy = false;
        for manager in [false, true] {
            let p = match (manager, &mut self.manager) {
                (false, _) => &mut self.popup,
                (true, Some(m)) => m,
                _ => continue,
            };
            if !p.shown || !p.dirty {
                continue;
            }
            p.dirty = p.advance(&self.cfg, dt, self.animate);
            let moving = p.dirty;
            busy |= moving;
            self.render(manager, moving);
        }
        self.last_tick = busy.then_some(now);
        busy
    }

    fn render(&mut self, manager: bool, vsync: bool) {
        self.upload();
        let Some(gfx) = &self.gfx else { return };
        let p = if manager { self.manager.as_mut().unwrap() } else { &mut self.popup };
        let (w, h) = p.client();
        if w == 0 || h == 0 {
            return;
        }
        let layout = p.layout(&self.cfg);
        let mut surface = match p.surface.take().map_or_else(|| gfx.surface(p.hwnd, w, h), Ok) {
            Ok(s) => s,
            Err(_) => return self.lose_device(),
        };
        let scene = scene(p, &self.cfg, &layout, self.theme, &self.bitmaps, &self.running, p.view_h());
        let done = gfx.render(&mut surface, w, h, p.scale, vsync, |g| view::draw(g, &scene));
        p.surface = Some(surface);
        if done.is_err() {
            self.lose_device();
        }
    }

    /// Driver update, GPU reset or sleep: start over with a new device on the next frame.
    fn lose_device(&mut self) {
        self.free_device();
        self.popup.dirty = true;
        if let Some(m) = &mut self.manager {
            m.dirty = true;
        }
    }

    fn free_device(&mut self) {
        self.popup.surface = None;
        if let Some(m) = &mut self.manager {
            m.surface = None;
        }
        self.bitmaps.clear();
        self.gfx = None;
    }

    fn rest_later(&self) {
        unsafe { SetTimer(Some(self.host), TIMER_REST, 10_000, None) };
    }

    /// Nothing on screen for a while: give graphics memory back.
    fn rest(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.host), TIMER_REST);
            if self.popup.shown || self.manager.is_some() {
                return;
            }
            self.free_device();
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    // ------------------------------------------------------------ popup

    /// `at` is the taskbar button; without it the pointer decides. An inactive popup closes when the pointer leaves.
    fn open(&mut self, id: &str, at: Option<POINT>, activate: bool) {
        if self.popup.shown && !self.popup.closing && self.popup.group == id {
            if activate && self.loose.is_some() {
                self.keep_open();
                running::focus(self.popup.hwnd);
            } else if activate && self.popup.opened.elapsed() > REOPEN_GUARD {
                self.close_popup();
            }
            return;
        }
        if self.closed.take().is_some_and(|(g, t)| g == id && t.elapsed() < REOPEN_GUARD) {
            return;
        }
        let _ = unsafe { KillTimer(Some(self.host), TIMER_HIDE) };
        self.scan_windows();
        self.animate = animations();
        self.theme = theme();
        let p = &mut self.popup;
        p.group = id.into();
        p.reset_input();
        p.focus = None;
        p.scroll = 0.0;
        p.glide.clear();
        p.shown = true;
        p.closing = false;
        p.opened = Instant::now();
        self.anchor = anchor(at);
        self.place_popup();
        self.popup.advance(&self.cfg, 0.0, false);
        self.popup.dirty = false;
        self.render(false, false);
        self.play((SLIDE, 0.0), (0.0, 1.0), OPEN_SECS);
        let _ = unsafe { ShowWindow(self.popup.hwnd, SW_SHOWNA) };
        self.keep_open();
        if activate {
            running::focus(self.popup.hwnd);
        }
        let front = unsafe { GetForegroundWindow() };
        // Also when Windows refused to bring it to the front: then no click elsewhere would ever close it.
        if !activate || (front != self.popup.hwnd && !front.is_invalid()) {
            self.loose = Some(0);
            unsafe { SetTimer(Some(self.host), TIMER_LEAVE, 100, None) };
        }
        self.update_strip();
    }

    /// Finds out which items are running, off this thread; the marks appear when the answer comes.
    fn scan_windows(&mut self) {
        self.running.clear();
        let (host, out) = (self.host.0 as isize, self.scan.clone());
        std::thread::spawn(move || {
            shell::init_com();
            *out.lock().unwrap() = running::windows();
            post(host, WM_SCANNED);
        });
    }

    fn play(&self, from: (f32, f32), to: (f32, f32), secs: f64) {
        if let (Some(g), Some(s)) = (&self.gfx, &self.popup.surface) {
            let k = self.popup.scale;
            let secs = if self.animate { secs } else { 0.001 };
            let _ = g.animate(s, (from.0 * k, from.1), (to.0 * k, to.1), secs);
        }
    }

    /// Sizes the popup for its group and puts it next to the taskbar button that was clicked.
    fn place_popup(&mut self) {
        let (centre, area, scale) = self.anchor;
        let p = &mut self.popup;
        p.scale = scale;
        let l = p.layout(&self.cfg);
        let px = |v: f32| (v * scale).ceil() as i32;
        let (w, h) = (px(l.w + 2.0 * MARGIN), px(l.h + 2.0 * MARGIN).min(area.bottom - area.top));
        let x = (centre.x - w / 2).clamp(area.left, (area.right - w).max(area.left));
        let y = (centre.y - h / 2).clamp(area.top, area.bottom - h);
        let _ = unsafe { SetWindowPos(p.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE) };
    }

    fn close_popup(&mut self) {
        if !self.popup.shown || self.popup.closing {
            return;
        }
        self.keep_open();
        self.popup.closing = true;
        self.popup.drop = None;
        self.popup.reset_input();
        self.closed = Some((self.popup.group.clone(), Instant::now()));
        self.play((0.0, 1.0), (SLIDE * 0.6, 0.0), CLOSE_SECS);
        unsafe { SetTimer(Some(self.host), TIMER_HIDE, (CLOSE_SECS * 1000.0) as u32 + 10, None) };
        self.update_strip();
    }

    fn hide_popup(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.host), TIMER_HIDE);
            if self.popup.closing {
                let _ = ShowWindow(self.popup.hwnd, SW_HIDE);
                self.popup.shown = false;
                self.popup.closing = false;
            }
        }
        self.rest_later();
    }

    // ------------------------------------------------------------ manager

    fn open_manager(&mut self) {
        self.close_popup();
        if self.manager.is_none() {
            let (_, area, scale) = anchor(None);
            let (w, h) = ((780.0 * scale) as i32, ((640.0 * scale) as i32).min(area.bottom - area.top));
            let (x, y) = ((area.left + area.right - w) / 2, (area.top + area.bottom - h) / 2);
            let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
            let Ok(hwnd) = window(PANE, &"BarStack".into(), WS_EX_NOREDIRECTIONBITMAP, WS_OVERLAPPEDWINDOW, r, None) else { return };
            dark_title(hwnd, self.theme.dark);
            let mut p = Pane::new(hwnd, Mode::Manager);
            p.scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
            p.shown = true;
            p.advance(&self.cfg, 0.0, false);
            self.manager = Some(p);
            self.scan_windows();
            self.render(true, false);
        }
        let h = self.manager.as_ref().unwrap().hwnd;
        unsafe {
            let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(h);
        }
    }

    // ------------------------------------------------------------ input

    fn item_at(&self, h: HWND, x: i32, y: i32) -> Option<Item> {
        let p = if h == self.popup.hwnd { &self.popup } else { self.manager.as_ref()? };
        let (x, y) = p.at(x, y);
        let Hit::Tile(s, i) = p.layout(&self.cfg).hit(x, y) else { return None };
        p.groups(&self.cfg)[s].items.get(i).cloned()
    }

    fn mouse_move(&mut self, h: HWND, x: i32, y: i32) {
                if let Some((p, cfg)) = self.pane(h).filter(|p| !p.0.closing) {
            let (x, y) = p.at(x, y);
            let layout = p.layout(cfg);
            if p.hover == Hit::None {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = unsafe { TrackMouseEvent(&mut t) };
            }
            if let (Some(Press { hit: Hit::Tile(s, i), x: px, y: py }), None) = (&p.press, &p.drag)
                && (x - px).hypot(y - py) > 5.0
                && let Some(item) = p.groups(cfg).get(*s).and_then(|g| g.items.get(*i))
            {
                let r = layout.secs[*s].tiles[*i];
                p.drag = Some(Drag { id: item.id.clone(), grab: (px - r.x, py - r.y), at: (r.x, r.y), slot: (*s, *i), preview: cfg.clone() });
                p.focus = None;
            }
            if let Some(d) = &mut p.drag {
                d.at = (x - d.grab.0, y - d.grab.1);
                p.dirty = true;
                if let Some(to) = layout.slot(x, y).filter(|to| *to != d.slot) {
                    let first = if p.mode == Mode::Popup { d.preview.groups.iter().position(|g| g.id == p.group).unwrap_or(0) } else { 0 };
                    let group = d.preview.groups[first + to.0].id.clone();
                    let (id, before) = (d.id.clone(), d.preview.clone());
                    if d.preview.move_item(&id, &group, to.1).is_ok() {
                        let at = d.preview.groups[first + to.0].items.iter().position(|i| i.id == id).unwrap_or(to.1);
                        if (to.0, at) == d.slot {
                            d.preview = before;
                        }
                        d.slot = (to.0, at);
                    }
                }
            } else {
                let hit = layout.hit(x, y);
                if hit != p.hover {
                    p.hover = hit;
                    p.dirty = true;
                }
            }
        }
    }

    fn mouse_down(&mut self, h: HWND, x: i32, y: i32) {
        let mut outside = false;
        if let Some((p, cfg)) = self.pane(h).filter(|p| !p.0.closing) {
            let (x, y) = p.at(x, y);
            let l = p.layout(cfg);
            outside = p.mode == Mode::Popup && !R::new(0.0, p.scroll, l.w, p.view_h()).has(x, y);
            p.press = Some(Press { hit: l.hit(x, y), x, y });
            p.dirty = true;
            unsafe { SetCapture(h) };
        }
        if outside {
            self.close_popup();
        }
    }

    fn mouse_up(&mut self, h: HWND, x: i32, y: i32) {
        let (mut clicked, mut dropped) = (Hit::None, None);
        if let Some((p, cfg)) = self.pane(h) {
            let (x, y) = p.at(x, y);
            let press = p.press.take();
            if let Some(d) = p.drag.take() {
                // Let go from where the tile is, so it glides into its slot.
                if let Some(a) = p.glide.get_mut(&d.id) {
                    (a.x, a.y) = d.at;
                }
                let group = d.preview.groups.iter().find(|g| g.items.iter().any(|i| i.id == d.id)).map(|g| g.id.clone());
                dropped = group.map(|g| (d.id, g, d.slot.1));
            } else if let Some(press) = press
                && press.hit == p.layout(cfg).hit(x, y)
            {
                clicked = press.hit;
            }
            p.dirty = true;
        }
        let _ = unsafe { ReleaseCapture() };
        if let Some((id, group, at)) = dropped {
            self.edit(h, |c| c.move_item(&id, &group, at));
            return;
        }
        let popup = h == self.popup.hwnd;
        match clicked {
            Hit::Tile(..) if popup => {
                if let Some(item) = self.item_at(h, x, y) {
                    let new = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                    self.close_popup();
                    self.start(item, new);
                }
            }
            Hit::Add(s) => self.add_menu(h, s),
            Hit::More(_) if popup => self.open_manager(),
            Hit::More(s) => self.group_menu(h, s),
            Hit::NewGroup => self.start_edit(h, Edit::NewGroup, ""),
            _ => {}
        }
    }

    fn key(&mut self, h: HWND, vk: VIRTUAL_KEY) {
        if h != self.popup.hwnd || self.popup.closing {
            return;
        }
        let l = self.popup.layout(&self.cfg);
        let step = |dx, dy| l.step(self.popup.focus, dx, dy);
        self.popup.focus = match vk {
            VK_LEFT => step(-1, 0),
            VK_RIGHT => step(1, 0),
            VK_UP => step(0, -1),
            VK_DOWN => step(0, 1),
            VK_ESCAPE if self.popup.drag.is_some() => return self.popup.reset_input(),
            VK_ESCAPE => return self.close_popup(),
            VK_RETURN => {
                let item = self.popup.focus.and_then(|i| self.popup.groups(&self.cfg).first()?.items.get(i).cloned());
                if let Some(item) = item {
                    self.close_popup();
                    self.start(item, false);
                }
                return;
            }
            _ => return,
        };
        if let Some(r) = self.popup.focus.and_then(|i| l.secs[0].tiles.get(i)) {
            let (top, view) = (self.popup.scroll, self.popup.view_h());
            self.popup.scroll = top.min(r.y - 8.0).max(r.y + r.h + 8.0 - view).max(0.0);
        }
        self.popup.dirty = true;
    }

    fn dragged(&mut self, h: HWND, e: DropEv) {
        let Some((p, cfg)) = self.pane(h) else { return };
        let group = |p: &Pane, at: POINT| {
            let mut at = at;
            let _ = unsafe { ScreenToClient(h, &mut at) };
            let (x, y) = p.at(at.x, at.y);
            p.layout(cfg).slot(x, y).map(|s| s.0)
        };
        p.dirty = true;
        match e {
            DropEv::Over(at) => p.drop = group(p, at),
            DropEv::Leave => p.drop = None,
            DropEv::Drop(at, items) => {
                p.drop = None;
                if let Some(id) = group(p, at).and_then(|s| Some(p.groups(cfg).get(s)?.id.clone())) {
                    self.add_dropped(h, &id, items);
                }
            }
        }
    }

    fn add_dropped(&mut self, h: HWND, group: &str, items: Vec<Dropped>) {
        self.add(h, group, items.into_iter().map(Dropped::item).collect());
    }

    fn add(&mut self, h: HWND, group: &str, items: Vec<Res<Item>>) {
        self.edit(h, |c| items.into_iter().try_for_each(|i| c.put_item(group, i?).map(|_| ())));
    }

    // ------------------------------------------------------------ menus

    fn group_at(&self, h: HWND, s: usize) -> Option<Group> {
        let p = if h == self.popup.hwnd { &self.popup } else { self.manager.as_ref()? };
        p.groups(&self.cfg).get(s).cloned()
    }

    fn add_menu(&mut self, h: HWND, s: usize) {
        let Some(g) = self.group_at(h, s) else { return };
        let pins = shell::pins();
        let mut from_pins = Menu::new();
        for (i, (_, item)) in pins.iter().enumerate() {
            from_pins.item(100 + i, &item.name);
        }
        let mut m = Menu::new();
        m.item(1, "Ứng dụng đã cài…");
        if !pins.is_empty() {
            m.sub("Từ taskbar", from_pins);
        }
        m.item(2, "Tệp…").item(3, "Thư mục…").item(4, "Địa chỉ web…");
        let items = match m.show(h) {
            1 => apps::pick(h).map(Ok).into_iter().collect(),
            2 => pick_files(h, false),
            3 => pick_files(h, true),
            4 => return self.start_edit(h, Edit::Url(g.id), "https://"),
            n if n >= 100 => vec![Ok(pins[n - 100].1.clone())],
            _ => return,
        };
        let _ = unsafe { SetForegroundWindow(h) };
        self.add(h, &g.id, items);
    }

    fn context_menu(&mut self, h: HWND, x: i32, y: i32) {
        if let Some(item) = self.item_at(h, x, y) {
            return self.item_menu(h, item);
        }
        let Some(p) = &self.manager else { return };
        if h == p.hwnd {
            let (x, y) = p.at(x, y);
            if let Hit::Head(s) = p.layout(&self.cfg).hit(x, y) {
                self.group_menu(h, s);
            }
        }
    }

    fn item_menu(&mut self, h: HWND, item: Item) {
        let here = self.cfg.groups.iter().find(|g| g.items.iter().any(|i| i.id == item.id)).map(|g| g.id.clone());
        let others: Vec<_> = self.cfg.groups.iter().filter(|g| Some(&g.id) != here.as_ref()).cloned().collect();
        let mut to = Menu::new();
        for (i, g) in others.iter().enumerate() {
            to.item(100 + i, &g.name);
        }
        let mut m = Menu::new();
        let open = self.running.contains_key(&item.id);
        m.item(1, if open { "Mở thêm cửa sổ mới" } else { "Mở" });
        if !shell::is_uri(&item.target) {
            m.item(2, "Mở bằng quyền quản trị").item(3, "Mở vị trí tệp");
        }
        m.line().item(4, "Đổi tên").item(5, "Đổi icon…");
        if item.icon.is_some() {
            m.item(6, "Dùng icon gốc");
        }
        if !others.is_empty() {
            m.sub("Chuyển sang", to);
        }
        m.line().item(7, "Bỏ khỏi cụm");
        let id = item.id.clone();
        match m.show(h) {
            n @ (1 | 2) => {
                self.close_popup();
                shell::launch(item, n == 2);
            }
            3 => {
                self.close_popup();
                shell::reveal(&item.target);
            }
            4 => self.start_edit(h, Edit::Item(id), &item.name),
            5 => {
                if let Some(icon) = pick_icon(h) {
                    self.edit(h, |c| Ok(c.item_mut(&id)?.icon = Some(icon)));
                }
            }
            6 => drop(self.edit(h, |c| Ok(c.item_mut(&id)?.icon = None))),
            7 => drop(self.edit(h, |c| c.remove_item(&id))),
            n if n >= 100 => drop(self.edit(h, |c| c.move_item(&id, &others[n - 100].id, usize::MAX))),
            _ => {}
        }
    }

    fn group_menu(&mut self, h: HWND, s: usize) {
        let Some(g) = self.group_at(h, s) else { return };
        let mut m = Menu::new();
        m.item(5, "Mở tất cả").line().item(1, "Đổi tên").item(2, "Đổi icon…");
        if g.icon.is_some() {
            m.item(3, "Dùng icon ghép");
        }
        m.line().item(4, "Xoá cụm");
        match m.show(h) {
            1 => self.rename_group(h, &g.id),
            5 => self.launch_all(&g.id),
            2 => {
                if let Some(icon) = pick_icon(h) {
                    self.edit(h, |c| Ok(c.group_mut(&g.id)?.icon = Some(icon)));
                }
            }
            3 => drop(self.edit(h, |c| Ok(c.group_mut(&g.id)?.icon = None))),
            4 => {
                let ask = format!("Xoá cụm \"{}\" cùng {} mục trong đó?\nỨng dụng và tệp gốc không bị ảnh hưởng.", g.name, g.items.len());
                let yes = g.items.is_empty()
                    || unsafe { MessageBoxW(Some(h), &HSTRING::from(ask), w!("BarStack"), MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2) } == IDOK;
                if yes {
                    self.edit(h, |c| c.remove_group(&g.id));
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ inline editor

    fn rename_group(&mut self, h: HWND, id: &str) {
        if let Some(name) = self.cfg.group(id).map(|g| g.name.clone()) {
            self.start_edit(h, Edit::Group(id.into()), &name);
        }
    }

    fn start_edit(&mut self, h: HWND, what: Edit, text: &str) {
        self.finish_edit(true);
        let accent = self.theme.accent;
        let cfg = &self.cfg;
        let Some(p) = (if h == self.popup.hwnd { Some(&mut self.popup) } else { self.manager.as_mut() }) else { return };
        let l = p.layout(cfg);
        let groups = p.groups(cfg);
        let place = match &what {
            Edit::Item(id) => groups.iter().zip(&l.secs).find_map(|(g, s)| {
                let r = s.tiles[g.items.iter().position(|i| i.id == *id)?];
                Some(R::new(r.x, r.y + 52.0, r.w, 26.0))
            }),
            Edit::NewGroup => None,
            Edit::Group(id) | Edit::Url(id) => groups.iter().position(|g| g.id == *id).map(|i| {
                let r = l.secs[i].head;
                R::new(r.x + 2.0, r.y + 6.0, (l.secs[i].add.x - r.x - 8.0).min(320.0), 28.0)
            }),
        };
        let place = place.or(l.new_group.map(|r| R::new(r.x, r.y + 3.0, 240.0, 28.0)));
        let Some(place) = place else { return };
        if p.mode == Mode::Manager {
            let max = (l.h - p.view_h()).max(0.0);
            p.scroll = p.scroll.max(place.y + place.h + 100.0 - p.view_h()).min(place.y - 8.0).clamp(0.0, max);
            p.dirty = true;
        }
        let r = p.screen(place);
        let (w, height) = (r.right - r.left, r.bottom - r.top);
        unsafe {
            let ex = WS_EX_TOOLWINDOW | if p.mode == Mode::Popup { WS_EX_TOPMOST } else { Default::default() };
            let Ok(hwnd) = window(EDITOR, &HSTRING::new(), ex, WS_POPUP | WS_CLIPCHILDREN, r, Some(h)) else { return };
            let line = (18.0 * p.scale) as i32;
            let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE((ES_AUTOHSCROLL | if matches!(what, Edit::Item(_)) { ES_CENTER } else { 0 }) as u32);
            let Ok(edit) = CreateWindowExW(Default::default(), w!("EDIT"), &HSTRING::from(text), style, 5, (height - line) / 2, w - 10, line, Some(hwnd), None, Some(instance()), None)
            else {
                let _ = DestroyWindow(hwnd);
                return;
            };
            let px = -(13.0 * p.scale) as i32;
            let font = CreateFontW(px, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, Default::default(), Default::default(), CLEARTYPE_QUALITY, 0, w!("Segoe UI Variable Text"));
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), None);
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(if matches!(what, Edit::Url(_)) { text.len() } else { 0 })), Some(LPARAM(-1)));
            let border = COLORREF((accent & 0xFF) << 16 | accent & 0xFF00 | accent >> 16);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as _, 4);
            let corner = DWMWCP_ROUNDSMALL;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(Some(edit));
            self.editor = Some(Editor { hwnd, edit, font, pane: h, what });
        }
    }

    fn finish_edit(&mut self, keep: bool) {
        let Some(e) = self.editor.take() else { return };
        let mut buf = [0u16; 2048];
        let ours = unsafe {
            GetWindowTextW(e.edit, &mut buf);
            let front = GetForegroundWindow();
            let ours = GetWindowThreadProcessId(front, None) == GetCurrentThreadId();
            if ours {
                let _ = SetForegroundWindow(e.pane);
            }
            let _ = DestroyWindow(e.hwnd);
            let _ = DeleteObject(e.font.into());
            ours
        };
        let text = shell::from_wide(&buf).trim().to_string();
        if keep && !text.is_empty() {
            match e.what {
                Edit::Item(id) => drop(self.edit(e.pane, |c| Ok(c.item_mut(&id)?.name = text))),
                Edit::Group(id) => drop(self.edit(e.pane, |c| Ok(c.group_mut(&id)?.name = text))),
                Edit::NewGroup => drop(self.edit(e.pane, |c| Ok(c.add_group(&text)))),
                Edit::Url(_) if text == "https://" => {}
                Edit::Url(group) => {
                    let url = if shell::is_uri(&text) { text } else { format!("https://{text}") };
                    self.add(e.pane, &group, vec![shell::resolve_target(&url)]);
                }
            }
        }
        if !ours {
            self.close_popup();
        }
    }
}

fn scene<'a>(p: &'a Pane, cfg: &'a Config, layout: &'a Layout, theme: Theme, icons: &'a HashMap<String, Option<ID2D1Bitmap1>>, running: &'a HashMap<String, isize>, view_h: f32) -> Scene<'a> {
    Scene {
        mode: p.mode,
        groups: p.groups(cfg),
        layout,
        theme,
        hover: p.hover,
        pressed: p.press.is_some(),
        focus: p.focus,
        glide: &p.glide,
        drag: p.drag.as_ref().map(|d| (d.id.as_str(), d.at.0, d.at.1)),
        scroll: p.scroll,
        view_h,
        icons,
        running,
        drop: p.drop,
    }
}

fn dark_title(h: HWND, dark: bool) {
    let on = BOOL(dark as i32);
    let _ = unsafe { DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const _ as _, 4) };
}

/// (point to centre on, area the popup may use, scale). Works for a taskbar on any edge, hidden or not.
fn anchor(button: Option<POINT>) -> (POINT, RECT, f32) {
    unsafe {
        let mut at = button.unwrap_or_default();
        if button.is_none() {
            let _ = GetCursorPos(&mut at);
        }
        let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut dpi_y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let (full, mut area) = (info.rcMonitor, info.rcWork);
        let bar = GetAncestor(WindowFromPoint(at), GA_ROOT);
        let mut name = [0u16; 64];
        GetClassNameW(bar, &mut name);
        if ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&shell::from_wide(&name).as_str()) {
            let mut b = RECT::default();
            let _ = GetWindowRect(bar, &mut b);
            if b.right - b.left > b.bottom - b.top {
                if b.top > (full.top + full.bottom) / 2 { area.bottom = area.bottom.min(b.top) } else { area.top = area.top.max(b.bottom) }
            } else if b.left > (full.left + full.right) / 2 {
                area.right = area.right.min(b.left)
            } else {
                area.left = area.left.max(b.right)
            }
        } else {
            // Opened from the keyboard or the command line: bottom centre of the monitor in use.
            at = POINT { x: (area.left + area.right) / 2, y: area.bottom };
        }
        (at, area, dpi as f32 / 96.0)
    }
}

struct Menu(HMENU);

impl Menu {
    fn new() -> Menu {
        Menu(unsafe { CreatePopupMenu() }.unwrap_or_default())
    }
    fn item(&mut self, id: usize, text: &str) -> &mut Menu {
        let _ = unsafe { AppendMenuW(self.0, MF_STRING, id, &HSTRING::from(text.replace('&', "&&"))) };
        self
    }
    fn check(&mut self, id: usize, text: &str, on: bool) -> &mut Menu {
        let _ = unsafe { AppendMenuW(self.0, if on { MF_CHECKED } else { MF_STRING }, id, &HSTRING::from(text)) };
        self
    }
    fn line(&mut self) -> &mut Menu {
        let _ = unsafe { AppendMenuW(self.0, MF_SEPARATOR, 0, None) };
        self
    }
    fn sub(&mut self, text: &str, sub: Menu) -> &mut Menu {
        let _ = unsafe { AppendMenuW(self.0, MF_POPUP, sub.0.0 as usize, &HSTRING::from(text)) };
        std::mem::forget(sub); // the parent destroys it
        self
    }
    /// The chosen id, 0 for none.
    fn show(self, owner: HWND) -> usize {
        let mut at = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut at);
            TrackPopupMenuEx(self.0, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, at.x, at.y, owner, None).0 as usize
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        let _ = unsafe { DestroyMenu(self.0) };
    }
}

fn pick_files(owner: HWND, folders: bool) -> Vec<Res<Item>> {
    let run = || -> Result<Vec<Res<Item>>> {
        unsafe {
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let base = d.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_NODEREFERENCELINKS | FOS_FORCEFILESYSTEM;
            d.SetOptions(if folders { base | FOS_PICKFOLDERS } else { base })?;
            d.Show(Some(owner))?;
            let list = d.GetResults()?;
            (0..list.GetCount()?).map(|i| Ok(shell::resolve_target(&shell::display_name(&list.GetItemAt(i)?, SIGDN_FILESYSPATH)?))).collect()
        }
    };
    run().unwrap_or_default() // cancelled
}

fn pick_icon(owner: HWND) -> Option<String> {
    let run = || -> Result<String> {
        unsafe {
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Icon, ảnh, chương trình"), pszSpec: w!("*.ico;*.png;*.jpg;*.webp;*.exe;*.dll") }])?;
            d.Show(Some(owner))?;
            let s = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = s.to_string();
            CoTaskMemFree(Some(s.0 as _));
            Ok(text?)
        }
    };
    run().ok()
}
