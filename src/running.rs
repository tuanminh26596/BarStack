//! Which items already have an open window, so the popup can mark them and switch instead of starting a second copy.
//! Looked up when a popup opens; nothing is watched in between. (Idea: AppGroup's running indicator, MIT.)
use crate::{shell, store::{Config, Item}};
use std::{collections::HashMap, path::Path};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        Storage::{EnhancedStorage::PKEY_AppUserModel_ID, Packaging::Appx::GetApplicationUserModelId},
        System::Threading::*,
        UI::{Shell::PropertiesSystem::*, WindowsAndMessaging::*},
    },
    core::*,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Win {
    pub hwnd: isize,
    /// Lower case.
    pub exe: String,
    pub app_ids: Vec<String>,
}

/// Windows the user could switch to on this desktop, front to back.
pub fn windows() -> Vec<Win> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if IsWindowVisible(h).as_bool() && !owned && ex & WS_EX_TOOLWINDOW.0 == 0 && cloaked == 0 {
                (*(out.0 as *mut Vec<HWND>)).push(h);
            }
        }
        true.into()
    }
    let mut found: Vec<HWND> = vec![];
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize)) };
    let mut processes: HashMap<u32, (String, Option<String>)> = HashMap::new();
    found
        .into_iter()
        .filter_map(|h| {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            let (exe, app) = processes.entry(pid).or_insert_with(|| process(pid)).clone();
            let app_ids = app.into_iter().chain(window_app(h)).map(|s| s.to_lowercase()).collect();
            (!exe.is_empty()).then_some(Win { hwnd: h.0 as isize, exe, app_ids })
        })
        .collect()
}

fn process(pid: u32) -> (String, Option<String>) {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return Default::default() };
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let exe = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n)
            .map(|_| shell::from_wide(&buf).to_lowercase())
            .unwrap_or_default();
        let mut n = buf.len() as u32;
        let app = GetApplicationUserModelId(p, &mut n, Some(PWSTR(buf.as_mut_ptr()))).is_ok().then(|| shell::from_wide(&buf));
        let _ = CloseHandle(p);
        (exe, app)
    }
}

fn window_app(h: HWND) -> Option<String> {
    unsafe {
        let ps: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let s = ps.GetValue(&PKEY_AppUserModel_ID).ok()?.to_string();
        (!s.is_empty()).then_some(s)
    }
}

/// The front window of an item, if it can be told for sure.
fn window_of(item: &Item, cfg: &Config, wins: &[Win]) -> Option<isize> {
    let target = shell::expand(&item.target).to_lowercase();
    if let Some(app) = target.strip_prefix("shell:appsfolder\\") {
        return wins.iter().find(|w| w.app_ids.iter().any(|a| a == app)).map(|w| w.hwnd);
    }
    // A script host runs many different things, and two entries for one program (browser profiles) cannot be told
    // apart by their windows. No mark is better than a wrong one.
    let twins = cfg.groups.iter().flat_map(|g| &g.items).filter(|i| i.target.eq_ignore_ascii_case(&item.target)).count();
    let path = Path::new(&target);
    if crate::icons::is_host(item) || twins > 1 || path.extension().is_none_or(|e| e != "exe") {
        return None;
    }
    // Launchers such as Discord's sit next to the versioned folder that holds the real program of the same name.
    let folder = format!("{}\\", path.parent()?.display());
    let file = format!("\\{}", path.file_name()?.to_str()?);
    wins.iter().find(|w| w.exe == target || (w.exe.starts_with(&folder) && w.exe.ends_with(&file))).map(|w| w.hwnd)
}

/// Item id -> window, for every item of the config that is running.
pub fn find(cfg: &Config, wins: &[Win]) -> HashMap<String, isize> {
    cfg.groups.iter().flat_map(|g| &g.items).filter_map(|i| Some((i.id.clone(), window_of(i, cfg, wins)?))).collect()
}

/// Brings a window to the front even when Windows would only flash it.
pub fn focus(h: HWND) -> bool {
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            return false;
        }
        if IsIconic(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(h);
        let front = GetForegroundWindow();
        if front != h {
            let (me, other) = (GetCurrentThreadId(), GetWindowThreadProcessId(front, None));
            if other != 0 && other != me && AttachThreadInput(me, other, true).as_bool() {
                let _ = SetForegroundWindow(h);
                let _ = AttachThreadInput(me, other, false);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, target: &str, args: Option<&str>) -> Item {
        Item { id: id.into(), name: id.into(), target: target.into(), args: args.map(Into::into), ..Default::default() }
    }

    fn win(hwnd: isize, exe: &str, app: &str) -> Win {
        Win { hwnd, exe: exe.into(), app_ids: vec![app.into()] }
    }

    #[test]
    fn finds_the_front_window_and_refuses_to_guess() {
        let mut cfg = Config::default();
        cfg.add_group("g");
        cfg.groups[0].items = vec![
            item("discord", "C:\\Users\\u\\Discord\\Discord.exe", Some("--processStart Discord.exe")),
            item("claude", "shell:AppsFolder\\Claude_x!Claude", None),
            item("bat", "C:\\Windows\\System32\\cmd.exe", Some("/k x")),
            item("work", "C:\\b\\brave.exe", Some("--profile-directory=1")),
            item("home", "C:\\b\\brave.exe", Some("--profile-directory=2")),
            item("web", "https://x.y", None),
            item("off", "C:\\off\\off.exe", None),
        ];
        let wins = [
            win(1, "c:\\users\\u\\discord\\app-1.0.9\\discord.exe", ""),
            win(2, "c:\\users\\u\\discord\\app-1.0.9\\discord.exe", ""),
            win(3, "c:\\program files\\windowsapps\\claude.exe", "claude_x!claude"),
            win(4, "c:\\windows\\system32\\cmd.exe", ""),
            win(5, "c:\\b\\brave.exe", ""),
            win(6, "c:\\other\\off.exe", ""),
        ];
        let found = find(&cfg, &wins);
        assert_eq!(found, HashMap::from([("discord".into(), 1), ("claude".into(), 3)]));
    }
}
