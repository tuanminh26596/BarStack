//! "Installed apps": a small window with a search box over everything in the Start menu, Store apps included.
//! Windows' own dialogs cannot be relied on for that folder: the file dialog falls back to Documents at random, the
//! folder browser shows it empty.
use crate::{app, shell, store::{Item, slug}};
use std::cell::RefCell;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::SetWindowTheme, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

const CLASS: PCWSTR = w!("BarStackApps");

/// (name, what starts it), by name.
pub fn installed() -> Vec<(String, String)> {
    let run = || -> Result<Vec<(String, String)>> {
        unsafe {
            let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
            let list: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
            let mut out = vec![];
            let mut next = [None];
            while list.Next(&mut next, None).is_ok() {
                let Some(item) = next[0].take() else { break };
                if let (Ok(name), Ok(id)) = (shell::display_name(&item, SIGDN_NORMALDISPLAY), shell::display_name(&item, SIGDN_PARENTRELATIVEPARSING)) {
                    out.push((name, format!("shell:AppsFolder\\{id}")));
                }
            }
            out.sort_by_key(|(name, _)| name.to_lowercase());
            Ok(out)
        }
    };
    run().unwrap_or_default()
}

/// Positions of the apps whose name contains the text, whatever the case and accents; names that start with it first.
fn search(apps: &[(String, String)], text: &str) -> Vec<usize> {
    if text.trim().is_empty() {
        return (0..apps.len()).collect();
    }
    let want = slug(text);
    let mut hits: Vec<_> = apps.iter().enumerate().filter_map(|(i, a)| Some((slug(&a.0).find(&want)? > 0, i))).collect();
    hits.sort();
    hits.into_iter().map(|h| h.1).collect()
}

struct Picker {
    apps: Vec<(String, String)>,
    shown: Vec<usize>,
    edit: HWND,
    list: HWND,
    done: bool,
    chosen: Option<usize>,
}

thread_local! {
    static PICKER: RefCell<Option<Picker>> = const { RefCell::new(None) };
}

fn finish(take: bool) {
    PICKER.with_borrow_mut(|p| {
        if let Some(p) = p {
            let at = unsafe { SendMessageW(p.list, LB_GETCURSEL, None, None) }.0;
            p.chosen = if take { p.shown.get(at as usize).copied() } else { None };
            // Enter without a match does nothing.
            p.done = !take || p.chosen.is_some();
        }
    });
}

fn fill() {
    let Some((edit, list)) = PICKER.with_borrow(|p| p.as_ref().map(|p| (p.edit, p.list))) else { return };
    let mut buf = [0u16; 200];
    unsafe { GetWindowTextW(edit, &mut buf) };
    let names: Vec<HSTRING> = PICKER.with_borrow_mut(|p| {
        let p = p.as_mut().unwrap();
        p.shown = search(&p.apps, &shell::from_wide(&buf));
        p.shown.iter().map(|i| HSTRING::from(&p.apps[*i].0)).collect()
    });
    unsafe {
        SendMessageW(list, WM_SETREDRAW, Some(WPARAM(0)), None);
        SendMessageW(list, LB_RESETCONTENT, None, None);
        for n in &names {
            SendMessageW(list, LB_ADDSTRING, None, Some(LPARAM(n.as_ptr() as isize)));
        }
        SendMessageW(list, LB_SETCURSEL, Some(WPARAM(0)), None);
        SendMessageW(list, WM_SETREDRAW, Some(WPARAM(1)), None);
        let _ = InvalidateRect(Some(list), None, true);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_COMMAND if (w.0 >> 16) as u32 == EN_CHANGE => fill(),
            WM_COMMAND if (w.0 >> 16) as u32 == LBN_DBLCLK => finish(true),
            WM_CLOSE => finish(false),
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_ERASEBKGND => {
                let dc = HDC(w.0 as _);
                let (back, ink) = if app::is_dark() { (0x2B2726, 0xF3F1F1) } else { (0xF8F7F7, 0x1F1C1B) };
                SetBkColor(dc, COLORREF(back));
                SetTextColor(dc, COLORREF(ink));
                SetDCBrushColor(dc, COLORREF(back));
                let brush = GetStockObject(DC_BRUSH);
                if m == WM_ERASEBKGND {
                    let mut r = RECT::default();
                    let _ = GetClientRect(h, &mut r);
                    FillRect(dc, &r, HBRUSH(brush.0));
                    return LRESULT(1);
                }
                return LRESULT(brush.0 as isize);
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

/// Waits for the user's choice. `None`: cancelled.
pub fn pick(owner: HWND) -> Option<Item> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: CLASS, hCursor: LoadCursorW(None, IDC_ARROW).ok()?, ..Default::default() };
        RegisterClassW(&class); // fails harmlessly the second time
        let k = GetDpiForWindow(owner) as f32 / 96.0;
        let px = |v: f32| (v * k) as i32;
        let mut o = RECT::default();
        let _ = GetWindowRect(owner, &mut o);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut info);
        let (w, h, area) = (px(380.0), px(480.0), info.rcWork);
        let x = ((o.left + o.right - w) / 2).clamp(area.left, (area.right - w).max(area.left));
        let y = ((o.top + o.bottom - h) / 2).clamp(area.top, (area.bottom - h).max(area.top));
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let win = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, CLASS, w!("Thêm ứng dụng"), style, x, y, w, h, Some(owner), None, Some(inst), None).ok()?;
        let dark = BOOL(app::is_dark() as i32);
        let _ = DwmSetWindowAttribute(win, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let mut c = RECT::default();
        let _ = GetClientRect(win, &mut c);
        let (pad, line) = (px(12.0), px(22.0));
        let make = |class, ex, style: u32, y, h| CreateWindowExW(ex, class, None, WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), pad, y, c.right - 2 * pad, h, Some(win), None, Some(inst), None);
        let edit = make(w!("EDIT"), WINDOW_EX_STYLE(0), WS_BORDER.0 | ES_AUTOHSCROLL as u32, pad, line + px(4.0));
        let top = 2 * pad + line;
        let list = make(w!("LISTBOX"), WINDOW_EX_STYLE(0), WS_VSCROLL.0 | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32, top, c.bottom - top - pad);
        let (Ok(edit), Ok(list)) = (edit, list) else {
            let _ = DestroyWindow(win);
            return None;
        };
        let font = CreateFontW(px(-14.0), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, Default::default(), Default::default(), CLEARTYPE_QUALITY, 0, w!("Segoe UI Variable Text"));
        for c in [edit, list] {
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), None);
            let _ = SetWindowTheme(c, if dark.as_bool() { w!("DarkMode_Explorer") } else { w!("Explorer") }, None);
        }
        SendMessageW(list, LB_SETITEMHEIGHT, Some(WPARAM(0)), Some(LPARAM(px(26.0) as isize)));
        SendMessageW(edit, windows::Win32::UI::Controls::EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(w!("Tìm ứng dụng").as_ptr() as isize)));
        PICKER.set(Some(Picker { apps: installed(), shown: vec![], edit, list, done: false, chosen: None }));
        fill();
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(win, SW_SHOW);
        let _ = SetForegroundWindow(win);
        let _ = SetFocus(Some(edit));
        let mut msg = MSG::default();
        while !PICKER.with_borrow(|p| p.as_ref().is_none_or(|p| p.done)) {
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                PostQuitMessage(0); // for the main loop
                break;
            }
            let ours = msg.hwnd == edit || msg.hwnd == list;
            match VIRTUAL_KEY(msg.wParam.0 as u16) {
                VK_RETURN if ours && msg.message == WM_KEYDOWN => finish(true),
                VK_ESCAPE if ours && msg.message == WM_KEYDOWN => finish(false),
                // The cursor stays in the search box; these keys belong to the list.
                VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT if msg.hwnd == edit && msg.message == WM_KEYDOWN => {
                    SendMessageW(list, WM_KEYDOWN, Some(msg.wParam), Some(msg.lParam));
                }
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        // Enabled first, or Windows would hand the focus to another program.
        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(win);
        let _ = DeleteObject(font.into());
        let mut p = PICKER.take()?;
        let (name, target) = p.apps.swap_remove(p.chosen?);
        Some(Item { name, target, ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ignores_accents_and_prefers_the_start_of_the_name() {
        let apps: Vec<_> = ["Máy tính", "Visual Studio Code", "Codex", "Zalo"].map(|n| (n.to_string(), String::new())).into();
        assert_eq!(search(&apps, "may ti"), [0]);
        assert_eq!(search(&apps, "code"), [2, 1]);
        assert_eq!(search(&apps, " "), [0, 1, 2, 3]);
        assert!(search(&apps, "photoshop").is_empty());
    }

    #[test]
    fn lists_installed_apps_that_can_be_started() {
        shell::init_com();
        let apps = installed();
        assert!(apps.len() > 10);
        assert!(apps.iter().all(|a| a.1.len() > "shell:AppsFolder\\".len()));
        assert!(crate::icons::load(&apps[0].1, 40).is_ok());
    }
}
