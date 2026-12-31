//! Drives the real app on a hidden desktop: its windows never appear on the user's screen, take focus or touch the
//! mouse. The hidden desktop has no taskbar, so the test builds one with the same window classes as Explorer's; that
//! also lets it crash, fill up and cover the strip. Not covered: how the strip looks on the real XAML taskbar.
use barstack::{
    app::{self, Command},
    shell,
    store::{self, Config, Item},
    view::{Hit, MARGIN, Mode, layout},
};
use std::{path::PathBuf, time::{Duration, Instant}};
use windows::{
    Win32::{Foundation::*, System::{StationsAndDesktops::*, Threading::*}, System::LibraryLoader::GetModuleHandleW, UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*}},
    core::*,
};

struct App(PROCESS_INFORMATION, PathBuf);

struct Taskbar {
    tray: HWND,
    start: HWND,
}

/// Explorer's taskbar as far as the strip can tell: same classes, own thread with a message loop.
fn fake_taskbar(desk: HDESK) -> Taskbar {
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            if m == WM_CLOSE {
                let _ = DestroyWindow(h);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            if m == WM_APP {
                // Explorer rebuilds its XAML layer: a child over the whole bar, on top of everything.
                let cover = CreateWindowExW(Default::default(), w!("Xaml"), None, WS_CHILD | WS_VISIBLE, 0, 0, 4000, 48, Some(h), None, None, None).unwrap();
                let _ = SetWindowPos(cover, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                return LRESULT(cover.0 as isize);
            }
            DefWindowProcW(h, m, w, l)
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let desk = desk.0 as isize;
    std::thread::spawn(move || unsafe {
        SetThreadDesktop(HDESK(desk as _)).unwrap();
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        for class in [w!("Shell_TrayWnd"), w!("Start"), w!("Xaml")] {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: class, ..Default::default() });
        }
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let tray = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("Shell_TrayWnd"), None, WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN, 0, h - 48, w, 48, None, None, Some(inst), None).unwrap();
        let start = CreateWindowExW(Default::default(), w!("Start"), None, WS_CHILD, 816, 0, 45, 48, Some(tray), None, Some(inst), None).unwrap();
        tx.send((tray.0 as isize, start.0 as isize)).unwrap();
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).into() {
            DispatchMessageW(&m);
        }
    });
    let (tray, start) = rx.recv().unwrap();
    Taskbar { tray: HWND(tray as _), start: HWND(start as _) }
}

impl Taskbar {
    fn strip(&self) -> Option<HWND> {
        unsafe { FindWindowExW(Some(self.tray), None, w!("BarStackStrip"), None) }.ok().filter(|h| unsafe { IsWindowVisible(*h) }.as_bool())
    }

    /// (left, width) of the strip inside the taskbar.
    fn place(&self) -> (i32, i32) {
        self.strip().map_or((0, 0), |h| {
            let r = rect(h);
            (r.left, r.right - r.left)
        })
    }

    fn move_start(&self, x: i32) {
        unsafe { SetWindowPos(self.start, None, x, 0, 45, 48, SWP_NOZORDER | SWP_NOACTIVATE) }.unwrap();
    }
}

fn rect(h: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r) }.unwrap();
    r
}

/// How long the window's thread takes to answer.
fn answer_ms(h: HWND) -> u128 {
    let t = Instant::now();
    let ok = unsafe { SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_NORMAL, 3000, None) }.0;
    assert!(ok != 0, "no answer");
    t.elapsed().as_millis()
}

/// Starts a program on the hidden desktop, never on the user's.
fn spawn(exe: &str, desktop: &str) -> PROCESS_INFORMATION {
    let mut desktop: Vec<u16> = format!("winsta0\\{desktop}\0").encode_utf16().collect();
    let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(desktop.as_mut_ptr()), ..Default::default() };
    let mut info = PROCESS_INFORMATION::default();
    unsafe { CreateProcessW(&HSTRING::from(exe), None, None, None, false, Default::default(), None, None, &start, &mut info) }.unwrap();
    info
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            let _ = TerminateProcess(self.0.hProcess, 1);
            WaitForSingleObject(self.0.hProcess, 3000);
        }
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

#[track_caller]
fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < end {
        if let Some(v) = f() {
            return v;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out: {what}");
}

fn windows_of(class: &str) -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe { (*(l.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    let mut all: Vec<HWND> = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize));
        all.retain(|h| {
            let mut b = [0u16; 64];
            GetClassNameW(*h, &mut b);
            IsWindowVisible(*h).as_bool() && barstack::shell::from_wide(&b) == class
        });
    }
    all
}

fn pane() -> Option<HWND> {
    windows_of("BarStackPane").first().copied()
}

#[track_caller]
fn post(h: HWND, m: u32, w: usize, x: f32, y: f32) {
    unsafe { PostMessageW(Some(h), m, WPARAM(w), LPARAM(((y as i32 as isize) << 16) | (x as i32 as isize & 0xFFFF))) }.expect("window is gone");
}

#[track_caller]
fn key(h: HWND, vk: VIRTUAL_KEY) {
    post(h, WM_KEYDOWN, vk.0 as usize, 0.0, 0.0);
}

fn ids(c: &Config, g: &str) -> Vec<String> {
    c.group(g).unwrap().items.iter().map(|i| i.id.clone()).collect()
}

/// Centre of anything in the pane, in window pixels.
fn geometry(h: HWND, mode: Mode, counts: &[usize]) -> impl Fn(Hit) -> (f32, f32) + use<> {
    let k = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h) } as f32 / 96.0;
    let mut r = RECT::default();
    unsafe { GetClientRect(h, &mut r) }.unwrap();
    let l = layout(mode, r.right as f32 / k, counts);
    let m = if mode == Mode::Popup { MARGIN } else { 0.0 };
    move |hit| {
        let r = match hit {
            Hit::Tile(s, i) => l.secs[s].tiles[i],
            Hit::Add(s) => l.secs[s].add,
            Hit::More(s) => l.secs[s].more,
            Hit::Head(s) => l.secs[s].head,
            Hit::NewGroup => l.new_group.unwrap(),
            Hit::None => unreachable!(),
        };
        ((r.x + r.w / 2.0 + m) * k, (r.y + r.h / 2.0 + m) * k)
    }
}

/// Picks a menu entry by its first letter. Arrow keys would start from wherever the user's pointer happens to be.
#[track_caller]
fn choose(owner: HWND, letter: char) {
    post(owner, WM_CHAR, letter as usize, 0.0, 0.0);
}

#[track_caller]
fn click(h: HWND, (x, y): (f32, f32)) {
    post(h, WM_LBUTTONDOWN, 1, x, y);
    post(h, WM_LBUTTONUP, 0, x, y);
}

#[track_caller]
fn drag(h: HWND, a: (f32, f32), b: (f32, f32)) {
    post(h, WM_LBUTTONDOWN, 1, a.0, a.1);
    for i in 1..=20 {
        let t = i as f32 / 20.0;
        post(h, WM_MOUSEMOVE, 1, a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    }
    post(h, WM_LBUTTONUP, 0, b.0, b.1);
}

#[test]
fn whole_app_on_a_hidden_desktop() {
    let home = std::env::temp_dir().join(format!("barstack-desktop-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    // One test in this binary, so nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var("BARSTACK_HOME", &home);
        std::env::set_var("BARSTACK_TEST", "1");
        std::env::set_var("LEAKED_VAR", "1");
    }
    let script = home.join("probe.js");
    std::fs::write(&script, "var s=new ActiveXObject('WScript.Shell'),f=new ActiveXObject('Scripting.FileSystemObject').CreateTextFile('out.tmp',true);\
        f.Write(s.CurrentDirectory+'|'+s.ExpandEnvironmentStrings('%LEAKED_VAR%'));f.Close();new ActiveXObject('Scripting.FileSystemObject').MoveFile('out.tmp','out.txt');").unwrap();
    store::update(|c| {
        c.add_group("A");
        c.add_group("B");
        for n in ["one", "two", "three"] {
            c.put_item("a", Item { name: n.into(), target: "C:\\Windows\\notepad.exe".into(), ..Default::default() })?;
        }
        let probe = Item {
            name: "probe".into(),
            target: "C:\\Windows\\System32\\wscript.exe".into(),
            args: Some(format!("//B \"{}\"", script.display())),
            cwd: Some(home.to_string_lossy().into()),
            ..Default::default()
        };
        c.put_item("b", probe)
    })
    .unwrap();

    let name = format!("BarStackTest{}", std::process::id());
    let desk = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let desk = CreateDesktopW(&HSTRING::from(&name), None, None, Default::default(), GENERIC_ALL.0, None).unwrap();
        SetThreadDesktop(desk).unwrap();
        shell::init_com();
        desk
    };
    let bar = fake_taskbar(desk);
    let _app = App(spawn(env!("CARGO_BIN_EXE_barstackw"), &name), home.clone());

    // The strip: a child of the taskbar right before Start, one button per group, and nothing in Alt+Tab.
    let strip = wait("strip", || bar.strip());
    wait("two buttons before Start", || (bar.place() == (816 - 4 - 88, 88)).then_some(()));
    assert!(windows_of("BarStackPane").is_empty() && windows_of("BarStackStrip").is_empty());
    let on = |i: i32| (22.0 + 44.0 * i as f32, 24.0);

    // A click opens the popup above that button; a second click closes it. (A hidden desktop has no foreground
    // window, so whether the popup gets the focus cannot be seen here.)
    click(strip, on(0));
    let popup = wait("popup", pane);
    let (p, s) = (rect(popup), rect(strip));
    assert_eq!((p.left + p.right) / 2, s.left + 22);
    assert_eq!(p.bottom, rect(bar.tray).top);
    std::thread::sleep(Duration::from_millis(450));
    click(strip, on(0));
    wait("second click closes", || pane().is_none().then_some(()));
    std::thread::sleep(Duration::from_millis(450));
    click(strip, on(0));
    let popup = wait("popup again", pane);

    // Drag the first tile onto the third.
    let at = geometry(popup, Mode::Popup, &[3]);
    drag(popup, at(Hit::Tile(0, 0)), at(Hit::Tile(0, 2)));
    wait("drag saved", || (ids(&store::load().unwrap(), "a") == ["two", "three", "one"]).then_some(()));

    // An edit from outside resizes the open popup.
    let width = || {
        let mut r = RECT::default();
        unsafe { GetWindowRect(popup, &mut r) }.unwrap();
        r.right - r.left
    };
    let before = width();
    store::update(|c| c.put_item("a", Item { name: "four".into(), target: "https://x.y".into(), ..Default::default() })).unwrap();
    wait("popup grows", || (width() > before).then_some(()));

    // "+", first entry: the picker of installed apps. Choose one and it lands in the group.
    let at = geometry(popup, Mode::Popup, &[4]);
    click(popup, at(Hit::Add(0)));
    wait("menu", || windows_of("#32768").first().copied());
    // The app is inside a menu loop now. The taskbar must not notice.
    let slow = (0..20).map(|_| answer_ms(bar.tray).max(answer_ms(strip))).max().unwrap();
    assert!(slow < 50, "taskbar waited {slow} ms");
    choose(popup, 'Ứ');
    let picker = wait("app picker", || windows_of("BarStackApps").first().copied());
    let part = |class| wait("picker controls", || unsafe { FindWindowExW(Some(picker), None, class, None) }.ok());
    let (search, list) = (part(w!("EDIT")), part(w!("LISTBOX")));
    let count = || unsafe { SendMessageW(list, LB_GETCOUNT, None, None) }.0;
    wait("all apps listed", || (count() > 10).then_some(()));
    // A search without a match: Enter does nothing. Then a real one, found without its accents or capitals.
    let write = |t: PCWSTR| unsafe { SendMessageW(search, WM_SETTEXT, None, Some(LPARAM(t.as_ptr() as isize))) };
    write(w!("khongcoappnay"));
    wait("no match", || (count() == 0).then_some(()));
    key(search, VK_RETURN);
    std::thread::sleep(Duration::from_millis(150));
    assert!(unsafe { IsWindow(Some(picker)) }.as_bool());
    let first = barstack::apps::installed()[0].clone();
    write(PCWSTR(HSTRING::from(first.0.to_lowercase()).as_ptr()));
    wait("one or more matches", || (count() > 0).then_some(()));
    key(search, VK_RETURN);
    let picked = wait("picked app saved", || store::load().unwrap().group("a").unwrap().items.get(4).cloned());
    assert_eq!((picked.name, picked.target.clone()), first);
    assert!(barstack::icons::load(&picked.target, 40).is_ok(), "the saved target must resolve");
    assert_eq!(pane(), Some(popup), "popup stays open behind the picker");

    key(popup, VK_ESCAPE);
    wait("Esc closes", || pane().is_none().then_some(()));

    // Keyboard launch, in the item's folder and with a clean environment.
    assert!(app::send(&Command::Open("b".into())));
    let popup = wait("popup B", pane);
    key(popup, VK_RIGHT);
    key(popup, VK_RETURN);
    let out = wait("launched", || std::fs::read_to_string(home.join("out.txt")).ok());
    let (dir, leak) = out.split_once('|').unwrap();
    assert_eq!(std::fs::canonicalize(dir).unwrap(), std::fs::canonicalize(&home).unwrap());
    assert_eq!(leak, "%LEAKED_VAR%", "the launcher's own variables must not reach the program");
    wait("closed after launch", || pane().is_none().then_some(()));

    // A running program is brought to the front instead of started again.
    let tool = "C:\\Windows\\System32\\charmap.exe";
    store::update(|c| c.put_item("b", Item { name: "tool".into(), target: tool.into(), ..Default::default() })).unwrap();
    let charmap = App(spawn(tool, &name), home.join("none"));
    let window = wait("tool window", || barstack::running::windows().into_iter().find(|w| w.exe.ends_with("charmap.exe")));
    let hwnd = HWND(window.hwnd as _);
    let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
    std::fs::remove_file(home.join("out.txt")).unwrap();
    click(strip, on(1));
    let popup = wait("popup B again", pane);
    std::thread::sleep(Duration::from_millis(300)); // the scan runs beside the popup
    key(popup, VK_RIGHT);
    key(popup, VK_RIGHT);
    key(popup, VK_RETURN);
    wait("tool restored", || (!unsafe { IsIconic(hwnd) }.as_bool()).then_some(()));
    // "Launch all" starts only what is not running.
    assert!(app::send(&Command::LaunchAll("b".into())));
    wait("launch all", || std::fs::read_to_string(home.join("out.txt")).ok());
    std::thread::sleep(Duration::from_millis(500));
    let copies = barstack::running::windows().into_iter().filter(|w| w.exe.ends_with("charmap.exe")).count();
    assert_eq!(copies, 1);
    drop(charmap);
    store::update(|c| c.remove_item("tool")).unwrap();

    // Hover: off by default; when on, the popup opens without taking focus and goes away with the pointer.
    let hover = |i| post(strip, WM_MOUSEMOVE, 0, on(i).0, on(i).1);
    hover(0);
    std::thread::sleep(Duration::from_millis(500));
    assert!(pane().is_none());
    store::update(|c| Ok(c.hover = true)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    hover(1);
    hover(0);
    let popup = wait("popup on hover", pane);
    assert!(unsafe { IsWindowVisible(popup) }.as_bool());
    wait("closes when the pointer is elsewhere", || pane().is_none().then_some(()));
    store::update(|c| Ok(c.hover = false)).unwrap();

    // Dragging a button reorders the groups; a new group appears by itself.
    drag(strip, on(0), on(1));
    let order = || store::load().unwrap().groups.iter().map(|g| g.id.clone()).collect::<Vec<_>>();
    wait("groups reordered", || (order() == ["b", "a"]).then_some(()));
    store::update(|c| c.move_group("a", 0)).unwrap();
    store::update(|c| Ok(c.add_group("C"))).unwrap();
    wait("third button", || (bar.place() == (812 - 132, 132)).then_some(()));
    store::update(|c| c.remove_group("c")).unwrap();
    wait("two buttons again", || (bar.place() == (724, 88)).then_some(()));

    // Start moves as programs open: the strip glides along.
    bar.move_start(600);
    let mut seen = vec![];
    wait("follows Start", || {
        seen.push(bar.place().0);
        (bar.place() == (508, 88)).then_some(())
    });
    seen.dedup();
    assert!(seen.len() > 3, "jumped instead of gliding: {seen:?}");

    // Too little room: a "more" button; none at all: hidden. Never over other icons.
    let widgets = shell::reg_dword(w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"), w!("TaskbarDa")) != Some(0);
    let left = if widgets { 164 } else { 4 };
    bar.move_start(left + 4 + 60);
    wait("one cell", || (bar.place() == (left + 16, 44)).then_some(()));
    click(strip, on(0));
    wait("menu of hidden groups", || windows_of("#32768").first().copied());
    let host = app::running().unwrap();
    choose(host, 'A');
    let popup = wait("popup of a hidden group", pane);
    key(popup, VK_ESCAPE);
    wait("closed again", || pane().is_none().then_some(()));
    bar.move_start(left + 20);
    wait("hidden without room", || bar.strip().is_none().then_some(()));
    bar.move_start(816);
    wait("back", || (bar.place() == (724, 88)).then_some(()));

    // The taskbar's own layer comes back on top: so does the strip, without a tug of war.
    let cpu = || {
        let (mut a, mut b, mut k, mut u) = Default::default();
        unsafe { GetProcessTimes(_app.0.hProcess, &mut a, &mut b, &mut k, &mut u) }.unwrap();
        (k.dwLowDateTime as u64 + u.dwLowDateTime as u64) / 10_000
    };
    let cover = unsafe { SendMessageW(bar.tray, WM_APP, None, None) };
    assert!(cover.0 != 0);
    wait("strip on top", || (unsafe { GetWindow(bar.tray, GW_CHILD) }.ok()? == strip).then_some(()));
    std::thread::sleep(Duration::from_millis(500));
    let before = cpu();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(cpu() - before <= 16, "busy at rest: {} ms", cpu() - before);

    // Explorer crashes and comes back.
    unsafe { SendMessageW(bar.tray, WM_CLOSE, None, None) };
    wait("strip gone with the taskbar", || (!unsafe { IsWindow(Some(strip)) }.as_bool()).then_some(()));
    let bar = fake_taskbar(desk);
    let created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let host = unsafe { FindWindowW(w!("BarStackStripHost"), None) }.unwrap();
    post(host, created, 0, 0.0, 0.0);
    wait("strip in the new taskbar", || (bar.place() == (724, 88)).then_some(()));
    click(bar.strip().unwrap(), on(1));
    let popup = wait("works again", pane);
    key(popup, VK_ESCAPE);
    wait("closed", || pane().is_none().then_some(()));

    // Manager: drag across groups, then create a group by typing its name.
    assert!(app::send(&Command::Manage));
    let manager = wait("manager", pane);
    let at = geometry(manager, Mode::Manager, &[5, 1]);
    drag(manager, at(Hit::Tile(0, 0)), at(Hit::Tile(1, 0)));
    wait("moved to B", || (ids(&store::load().unwrap(), "b") == ["two", "probe"]).then_some(()));
    let at = geometry(manager, Mode::Manager, &[4, 2]);
    click(manager, at(Hit::NewGroup));
    let editor = wait("name editor", || windows_of("BarStackEditor").first().copied());
    let edit = wait("edit box", || unsafe { FindWindowExW(Some(editor), None, w!("EDIT"), None) }.ok());
    let text = w!("Giải trí");
    unsafe { SendMessageW(edit, WM_SETTEXT, None, Some(LPARAM(text.as_ptr() as isize))) };
    key(edit, VK_RETURN);
    wait("group created", || store::load().unwrap().group("giai-tri").map(|_| ()));
    wait("its button", || (bar.place().1 == 132).then_some(()));

    assert!(app::send(&Command::Quit));
    assert_eq!(unsafe { WaitForSingleObject(_app.0.hProcess, 3000) }, WAIT_OBJECT_0, "quits by itself");
    assert!(bar.strip().is_none());
    assert!(answer_ms(bar.tray) < 50);
}
