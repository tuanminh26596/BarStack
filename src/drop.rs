//! Accepts what the user drags in: files, Start menu and Store apps, links from a browser.
//! WM_DROPFILES would only see files. (Idea of using shell item names: AppStack, MIT.)
use crate::shell;
use std::cell::Cell;
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, DataExchange::RegisterClipboardFormatW, Memory::*, Ole::*, SystemServices::MODIFIERKEYS_FLAGS},
        UI::Shell::*,
    },
    core::*,
};

/// Something the shell can start, with the name it shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Dropped {
    pub target: String,
    pub name: Option<String>,
}

#[derive(Debug)]
pub enum DropEv {
    /// Screen position.
    Over(POINT),
    Leave,
    Drop(POINT, Vec<Dropped>),
}

#[implement(IDropTarget)]
pub struct DropTarget {
    hwnd: HWND,
    sink: Box<dyn Fn(DropEv)>,
    /// Draws the picture that follows the pointer.
    helper: Option<IDropTargetHelper>,
    ok: Cell<bool>,
}

impl Dropped {
    pub fn item(self) -> crate::Res<crate::store::Item> {
        let mut item = shell::resolve_target(&self.target)?;
        if let Some(n) = self.name {
            item.name = n;
        }
        Ok(item)
    }
}

impl DropTarget {
    /// The thread must have called OleInitialize. Keep the result as long as the window lives.
    pub fn register(hwnd: HWND, sink: Box<dyn Fn(DropEv)>) -> Option<IDropTarget> {
        unsafe {
            let helper = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok();
            let target: IDropTarget = DropTarget { hwnd, sink, helper, ok: Cell::new(false) }.into();
            RegisterDragDrop(hwnd, &target).ok().map(|_| target)
        }
    }

    fn effect(&self, allowed: DROPEFFECT) -> DROPEFFECT {
        match self.ok.get() {
            true if allowed.0 & DROPEFFECT_LINK.0 != 0 => DROPEFFECT_LINK,
            true if allowed.0 & DROPEFFECT_COPY.0 != 0 => DROPEFFECT_COPY,
            _ => DROPEFFECT_NONE,
        }
    }
}

fn link(data: &IDataObject) -> Option<Dropped> {
    unsafe {
        let format = FORMATETC {
            cfFormat: RegisterClipboardFormatW(w!("UniformResourceLocatorW")) as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let mut medium = data.GetData(&format).ok()?;
        let mem = medium.u.hGlobal;
        let len = GlobalSize(mem) / 2;
        let p = GlobalLock(mem) as *const u16;
        let url = (!p.is_null()).then(|| shell::from_wide(std::slice::from_raw_parts(p, len)));
        let _ = GlobalUnlock(mem);
        ReleaseStgMedium(&mut medium);
        url.filter(|u| shell::is_uri(u)).map(|target| Dropped { target, name: None })
    }
}

pub fn read(data: &IDataObject) -> Vec<Dropped> {
    if let Some(l) = link(data) {
        return vec![l];
    }
    let run = || -> Result<Vec<Dropped>> {
        unsafe {
            let list: IShellItemArray = SHCreateShellItemArrayFromDataObject(data)?;
            (0..list.GetCount()?.min(200))
                .map(|i| {
                    let item = list.GetItemAt(i)?;
                    let target = shell::launchable(&shell::display_name(&item, SIGDN_DESKTOPABSOLUTEPARSING)?);
                    // Files are named by the same rule as on the command line; only apps bring their own name.
                    let name = if shell::is_uri(&target) { shell::display_name(&item, SIGDN_NORMALDISPLAY).ok() } else { None };
                    Ok(Dropped { target, name })
                })
                .collect()
        }
    };
    run().unwrap_or_default()
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let at = POINT { x: at.x, y: at.y };
        self.ok.set(data.as_ref().is_some_and(|d| !read(d).is_empty()));
        unsafe {
            *effect = self.effect(*effect);
            if let (Some(h), Some(d)) = (&self.helper, data.as_ref()) {
                let _ = h.DragEnter(self.hwnd, d, &at, *effect);
            }
        }
        if self.ok.get() {
            (self.sink)(DropEv::Over(at));
        }
        Ok(())
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let at = POINT { x: at.x, y: at.y };
        unsafe {
            *effect = self.effect(*effect);
            if let Some(h) = &self.helper {
                let _ = h.DragOver(&at, *effect);
            }
        }
        if self.ok.get() {
            (self.sink)(DropEv::Over(at));
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        if let Some(h) = &self.helper {
            let _ = unsafe { h.DragLeave() };
        }
        (self.sink)(DropEv::Leave);
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let at = POINT { x: at.x, y: at.y };
        let items = data.as_ref().map(read).unwrap_or_default();
        unsafe {
            *effect = self.effect(*effect);
            if let (Some(h), Some(d)) = (&self.helper, data.as_ref()) {
                let _ = h.Drop(d, &at, *effect);
            }
        }
        (self.sink)(DropEv::Drop(at, items));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    fn data(name: &str) -> IDataObject {
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(name), None).unwrap();
            item.BindToHandler(None, &BHID_DataObject).unwrap()
        }
    }

    #[test]
    fn files_and_store_apps_arrive_as_something_that_can_be_started() {
        shell::init_com();
        assert_eq!(read(&data("C:\\Windows\\notepad.exe")), [Dropped { target: "C:\\Windows\\notepad.exe".into(), name: None }]);
        let app = read(&data("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        assert_eq!(app[0].target, "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        let item = app[0].clone().item().unwrap();
        assert!(!item.name.is_empty() && !item.name.contains('!'));
    }

    #[test]
    fn a_window_reports_the_drag_and_the_drop() {
        shell::init_com();
        use std::{cell::RefCell, rc::Rc};
        let log = Rc::new(RefCell::new(vec![]));
        let l = log.clone();
        let sink = move |e| {
            l.borrow_mut().push(match e {
                DropEv::Over(p) => format!("over {}", p.x),
                DropEv::Leave => "leave".into(),
                DropEv::Drop(p, i) => format!("drop {} {}", p.x, i[0].target),
            })
        };
        unsafe {
            let h = CreateWindowExW(Default::default(), w!("STATIC"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None).unwrap();
            let t = DropTarget::register(h, Box::new(sink)).unwrap();
            let d = data("C:\\Windows\\notepad.exe");
            let mut effect = DROPEFFECT_COPY | DROPEFFECT_LINK;
            t.DragEnter(&d, Default::default(), POINTL { x: 1, y: 0 }, &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_LINK);
            t.DragLeave().unwrap();
            t.DragEnter(&d, Default::default(), POINTL { x: 2, y: 0 }, &mut effect).unwrap();
            t.Drop(&d, Default::default(), POINTL { x: 3, y: 0 }, &mut effect).unwrap();
            RevokeDragDrop(h).unwrap();
            DestroyWindow(h).unwrap();
        }
        assert_eq!(*log.borrow(), ["over 1", "leave", "over 2", "drop 3 C:\\Windows\\notepad.exe"]);
    }
}
