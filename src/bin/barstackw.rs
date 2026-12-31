#![windows_subsystem = "windows"]
//! The app itself. A pinned group runs `barstackw open <group>`: it wakes the resident copy and exits.
use barstack::app::{self, Command};
use windows::{Win32::UI::WindowsAndMessaging::*, core::*};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["open", group] => Command::Open(group.into()),
        ["manage"] => Command::Manage,
        _ => Command::Start,
    };
    if !app::send(&cmd)
        && let Err(e) = app::run(cmd)
    {
        unsafe { MessageBoxW(None, &HSTRING::from(e.to_string()), w!("BarStack"), MB_OK | MB_ICONERROR) };
    }
}
