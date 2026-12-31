//! Everything that talks to the Windows shell: shortcuts, taskbar pins, launching, start-up registration.
use crate::{Res, store::Item};
use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::*,
        Storage::{FileSystem::*},
        System::{Com::*, Environment::*, Registry::*, Threading::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

const APPS_FOLDER: &str = "::{4234d49b-0245-4df3-b780-3893943456e1}\\";
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn init_com() {
    // Also what drag and drop needs.
    let _ = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
}

/// The windowless app that owns the taskbar buttons; installed next to the CLI.
pub fn app_exe() -> PathBuf {
    std::env::current_exe().unwrap().with_file_name("barstackw.exe")
}

pub fn from_wide(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
}

fn some(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

pub fn expand(s: &str) -> String {
    let mut buf = [0u16; 2048];
    let n = unsafe { ExpandEnvironmentStringsW(&HSTRING::from(s), Some(&mut buf)) };
    if n == 0 || n as usize > buf.len() { s.into() } else { from_wide(&buf) }
}

/// Turns the shell's internal name of something into one that can be started.
pub fn launchable(name: &str) -> String {
    if name.to_lowercase().starts_with(APPS_FOLDER) {
        format!("shell:AppsFolder\\{}", &name[APPS_FOLDER.len()..])
    } else if name.starts_with("::") {
        format!("shell:{name}")
    } else if is_uri(name) || Path::new(name).is_absolute() {
        name.into()
    } else {
        // Depending on how it was reached, an app comes as its bare AppID.
        format!("shell:AppsFolder\\{name}")
    }
}

pub fn display_name(item: &IShellItem, kind: SIGDN) -> Result<String> {
    unsafe {
        let s = item.GetDisplayName(kind)?;
        let text = s.to_string();
        CoTaskMemFree(Some(s.0 as _));
        Ok(text?)
    }
}

/// Reads a shortcut into an item, so the entry survives the shortcut being unpinned or deleted.
pub fn read_link(path: &Path) -> Res<Item> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(&HSTRING::from(path), STGM_READ)?;
        let mut buf = [0u16; 2048];
        let _ = link.GetPath(&mut buf, std::ptr::null_mut(), 0);
        let mut target = from_wide(&buf);
        if target.is_empty() {
            // Store apps and shell folders have no file path, only a shell name.
            let pidl = link.GetIDList()?;
            let name = SHGetNameFromIDList(pidl, SIGDN_DESKTOPABSOLUTEPARSING);
            CoTaskMemFree(Some(pidl as _));
            let name = name?;
            target = launchable(&name.to_string()?);
            CoTaskMemFree(Some(name.0 as _));
        }
        buf[0] = 0;
        let _ = link.GetArguments(&mut buf);
        let args = some(from_wide(&buf));
        buf[0] = 0;
        let _ = link.GetWorkingDirectory(&mut buf);
        let cwd = some(expand(&from_wide(&buf)));
        buf[0] = 0;
        let mut index = 0;
        let _ = link.GetIconLocation(&mut buf, &mut index);
        let icon = some(expand(&from_wide(&buf)))
            .filter(|i| index != 0 || !i.eq_ignore_ascii_case(&target))
            .map(|i| if index == 0 { i } else { format!("{i},{index}") });
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into();
        Ok(Item { name, target, args, cwd, icon, ..Default::default() })
    }
}

pub fn write_link(path: &Path, exe: &Path, args: &str, icon: &Path) -> Res<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        link.SetArguments(&HSTRING::from(args))?;
        link.SetIconLocation(&HSTRING::from(icon), 0)?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(path), true)?;
        Ok(())
    }
}

pub fn pins_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar")
}

fn pinned_links() -> Vec<(PathBuf, Item)> {
    let Ok(dir) = std::fs::read_dir(pins_dir()) else { return vec![] };
    let mut v: Vec<_> = dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")))
        .filter_map(|p| read_link(&p).ok().map(|i| (p, i)))
        .collect();
    v.sort_by_key(|(p, _)| p.clone());
    v
}

/// What the user pinned to the taskbar, except leftovers of an older BarStack that needed pins.
pub fn pins() -> Vec<(PathBuf, Item)> {
    let ours = |i: &Item| Path::new(&i.target).file_name().is_some_and(|f| f.eq_ignore_ascii_case("barstackw.exe"));
    pinned_links().into_iter().filter(|(_, i)| !ours(i)).collect()
}

pub fn is_uri(s: &str) -> bool {
    s.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1 && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    })
}

/// Turns what the user or an agent typed into something that will still launch from any folder.
pub fn resolve_target(target: &str) -> Res<Item> {
    if is_uri(target) {
        let name = target.split("//").nth(1).and_then(|s| s.split('/').next()).unwrap_or(target).trim_start_matches("www.");
        return Ok(Item { name: name.into(), target: target.into(), ..Default::default() });
    }
    let mut path = std::path::absolute(expand(target))?;
    if !path.exists() {
        let mut buf = [0u16; 1024];
        let bare = !target.contains(['\\', '/']);
        let n = if bare { unsafe { SearchPathW(None, &HSTRING::from(target), w!(".exe"), Some(&mut buf), None) } } else { 0 };
        if n == 0 {
            return Err(format!("target not found: {}\nfix: pass an existing file or folder, a URL, or shell:AppsFolder\\<AppID>", path.display()).into());
        }
        path = from_wide(&buf).into();
    }
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
        return read_link(&path);
    }
    let name = if path.is_dir() { path.file_name() } else { path.file_stem() };
    let name = name.map_or(path.to_string_lossy(), |n| n.to_string_lossy()).into_owned();
    Ok(Item { name, target: path.to_string_lossy().into(), ..Default::default() })
}

/// Runs on its own thread: the shell can take a while (UAC, antivirus) and the popup must keep moving.
pub fn launch(item: Item, admin: bool) {
    std::thread::spawn(move || unsafe {
        init_com();
        let file = HSTRING::from(expand(&item.target));
        let args = HSTRING::from(item.args.as_deref().unwrap_or_default());
        let cwd = item.cwd.map(|c| expand(&c)).or_else(|| {
            let p = Path::new(&item.target);
            p.is_absolute().then(|| p.parent().map(|d| d.to_string_lossy().into_owned())).flatten()
        });
        let cwd = HSTRING::from(cwd.unwrap_or_default());
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC,
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            lpDirectory: PCWSTR(cwd.as_ptr()),
            lpVerb: if admin || item.admin { w!("runas") } else { PCWSTR::null() },
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // On failure the shell shows its own error dialog.
        let _ = ShellExecuteExW(&mut info);
    });
}

pub fn reveal(target: &str) {
    let args = format!("/select,\"{target}\"");
    launch(Item { target: "explorer.exe".into(), args: Some(args), ..Default::default() }, false);
}

/// Replaces our environment with the one a fresh login would get. Without this, everything launched from a popup
/// would inherit the variables of whatever started BarStack, or a PATH from before the last change.
pub fn refresh_env() {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), windows::Win32::Security::TOKEN_QUERY | windows::Win32::Security::TOKEN_DUPLICATE, &mut token).is_err() {
            return;
        }
        let mut block = std::ptr::null_mut();
        if CreateEnvironmentBlock(&mut block, Some(token), false).is_ok() {
            let mut fresh = vec![];
            let mut p = block as *const u16;
            while *p != 0 {
                let s = PCWSTR(p);
                fresh.push(String::from_utf16_lossy(s.as_wide()));
                p = p.add(s.as_wide().len() + 1);
            }
            let _ = DestroyEnvironmentBlock(block);
            let fresh: Vec<_> = fresh.iter().filter(|s| !s.starts_with('=')).filter_map(|s| s.split_once('=')).collect();
            for (k, _) in std::env::vars_os() {
                let k = k.to_string_lossy();
                if !k.is_empty() && !k.contains('=') && !k.starts_with("BARSTACK_") && !fresh.iter().any(|(f, _)| f.eq_ignore_ascii_case(&k)) {
                    std::env::remove_var(&*k);
                }
            }
            for (k, v) in fresh {
                std::env::set_var(k, v);
            }
        }
        let _ = CloseHandle(token);
    }
}

fn start_menu_link() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Microsoft\\Windows\\Start Menu\\Programs\\BarStack.lnk")
}

/// Start-up entry and Start menu shortcut.
pub fn setup() -> Res<()> {
    let exe = app_exe();
    if !exe.exists() {
        return Err(format!("{} is missing\nfix: cargo install --path <BarStack repo>", exe.display()).into());
    }
    write_link(&start_menu_link(), &exe, "manage", &exe)?;
    let cmd = HSTRING::from(format!("\"{}\"", exe.display()));
    let bytes = unsafe { std::slice::from_raw_parts(cmd.as_ptr() as *const u8, (cmd.len() + 1) * 2) };
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("BarStack"), REG_SZ.0, Some(bytes.as_ptr() as _), bytes.len() as u32) }.ok()?;
    Ok(())
}

pub fn unsetup() -> Res<()> {
    let _ = std::fs::remove_file(start_menu_link());
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("BarStack")) };
    if r != ERROR_FILE_NOT_FOUND {
        r.ok()?;
    }
    Ok(())
}

pub fn reg_dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let (mut v, mut n) = (0u32, 4u32);
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n)) };
    r.is_ok().then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_are_told_from_paths() {
        assert!(is_uri("https://a.b") && is_uri("ms-settings:display") && is_uri("shell:AppsFolder\\x!App"));
        assert!(!is_uri("C:\\a.exe") && !is_uri("notepad") && !is_uri("a b:c"));
    }

    #[test]
    fn targets_become_absolute_or_fail() {
        assert!(resolve_target("notepad").unwrap().target.to_lowercase().ends_with("\\notepad.exe"));
        assert!(Path::new(&resolve_target("Cargo.toml").unwrap().target).is_absolute());
        assert!(resolve_target("no\\such.exe").is_err());
        assert_eq!(resolve_target("https://www.github.com/a/b").unwrap().name, "github.com");
    }

    #[test]
    fn link_round_trip() {
        init_com();
        let dir = std::env::temp_dir().join(format!("barstack-lnk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (lnk, exe) = (dir.join("Sổ tay.lnk"), PathBuf::from("C:\\Windows\\System32\\notepad.exe"));
        write_link(&lnk, &exe, "open a b", Path::new("C:\\Windows\\explorer.exe")).unwrap();
        let i = resolve_target(lnk.to_str().unwrap()).unwrap();
        assert_eq!((i.name.as_str(), i.args.as_deref()), ("Sổ tay", Some("open a b")));
        assert!(i.target.eq_ignore_ascii_case(exe.to_str().unwrap()) && i.args.as_deref() == Some("open a b"));
        assert!(i.icon.unwrap().to_lowercase().ends_with("explorer.exe"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
