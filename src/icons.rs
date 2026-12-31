//! Icon pixels. Loading touches the disk and the shell, so it happens on a worker thread; drawing only sees `Pixels`.
use crate::{Res, shell::{expand, is_uri}, store::Item};
use std::path::Path;
use windows::{
    Win32::{
        Foundation::{GENERIC_READ, SIZE},
        Graphics::{Gdi::DeleteObject, Imaging::*},
        System::Com::*,
        UI::{Shell::*, WindowsAndMessaging::{DestroyIcon, HICON}},
    },
    core::*,
};

/// Premultiplied BGRA, top-down.
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

/// A program that only runs something else: `cmd /k ...`, `python script.py`.
pub fn is_host(item: &Item) -> bool {
    let stem = Path::new(&item.target).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    ["cmd", "powershell", "pwsh", "wt", "python", "pythonw", "py", "node", "wscript", "bash"].contains(&stem.as_str()) && item.args.is_some()
}

/// Which picture an entry shows. `None` means a coloured tile with the initials of its name: a console script or a
/// web address has no icon of its own, and ten identical cmd.exe icons would tell the user nothing.
pub fn source(item: &Item) -> Option<String> {
    if item.icon.is_some() {
        return item.icon.clone();
    }
    let t = item.target.to_lowercase();
    if t.starts_with("shell:") {
        return Some(item.target.clone());
    }
    let p = Path::new(&t);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let script = ["bat", "cmd", "ps1", "py", "pyw", "js", "vbs", "sh"].contains(&ext);
    (!is_uri(&t) && !is_host(item) && !script).then(|| item.target.clone())
}

pub fn load(source: &str, px: u32) -> Res<Pixels> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let source = expand(source);
        let (file, index) = match source.rsplit_once(',').map(|(f, i)| (f, i.trim().parse::<i32>())) {
            Some((f, Ok(i))) => (f, Some(i)),
            _ => (source.as_str(), None),
        };
        let ext = Path::new(file).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ["png", "jpg", "jpeg", "webp", "bmp"].contains(&ext.as_str()) {
            let dec = wic.CreateDecoderFromFilename(&HSTRING::from(file), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
            let frame = dec.GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h)?;
            let k = px as f32 / w.max(h).max(1) as f32;
            let scaler = wic.CreateBitmapScaler()?;
            let fit = |v: u32| ((v as f32 * k).round() as u32).max(1);
            scaler.Initialize(&frame, fit(w), fit(h), WICBitmapInterpolationModeFant)?;
            return pixels(&wic, &scaler.cast()?);
        }
        // Straight from the file: the shell's icon cache sometimes answers with a blank page for a healthy .exe.
        if index.is_some() || ext == "ico" || ext == "exe" {
            let mut icon = HICON::default();
            let found = SHDefExtractIconW(&HSTRING::from(file), index.unwrap_or(0), 0, Some(&mut icon), None, px);
            if found.is_ok() && !icon.is_invalid() {
                let bmp = wic.CreateBitmapFromHICON(icon);
                let _ = DestroyIcon(icon);
                return pixels(&wic, &bmp?.cast()?);
            }
            if ext != "exe" {
                return Err(format!("no icon in {source}").into());
            }
            // An .exe without its own icon: let the shell pick one.
        }
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        let hbmp = item.GetImage(SIZE { cx: px as i32, cy: px as i32 }, SIIGBF_ICONONLY)?;
        let bmp = wic.CreateBitmapFromHBITMAP(hbmp, Default::default(), WICBitmapUseAlpha);
        let _ = DeleteObject(hbmp.into());
        pixels(&wic, &bmp?.cast()?)
    }
}

unsafe fn pixels(wic: &IWICImagingFactory, src: &IWICBitmapSource) -> Res<Pixels> {
    unsafe {
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(src, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        conv.GetSize(&mut w, &mut h)?;
        let mut data = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut data)?;
        Ok(Pixels { w, h, data })
    }
}

pub fn png(p: &Pixels) -> Res<Vec<u8>> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let mem = SHCreateMemStream(None).ok_or("out of memory")?;
        let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&mem, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or("no frame")?;
        frame.Initialize(None)?;
        frame.SetSize(p.w, p.h)?;
        let bmp = wic.CreateBitmapFromMemory(p.w, p.h, &GUID_WICPixelFormat32bppPBGRA, p.w * 4, &p.data)?;
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(&bmp, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        frame.WriteSource(&conv, std::ptr::null())?;
        frame.Commit()?;
        enc.Commit()?;
        let mut st = STATSTG::default();
        mem.Stat(&mut st, STATFLAG_NONAME)?;
        let mut out = vec![0u8; st.cbSize as usize];
        mem.Seek(0, STREAM_SEEK_SET, None)?;
        mem.Read(out.as_mut_ptr() as _, out.len() as u32, None).ok()?;
        Ok(out)
    }
}

pub fn ico(images: &[Pixels]) -> Res<Vec<u8>> {
    let pngs = images.iter().map(png).collect::<Res<Vec<_>>>()?;
    let mut out = vec![0, 0, 1, 0];
    out.extend((images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len();
    for (p, data) in images.iter().zip(&pngs) {
        out.extend([p.w as u8, p.h as u8, 0, 0, 1, 0, 32, 0]); // 256 is stored as 0
        out.extend((data.len() as u32).to_le_bytes());
        out.extend((offset as u32).to_le_bytes());
        offset += data.len();
    }
    pngs.iter().for_each(|d| out.extend(d));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_get_letters_and_programs_get_their_icon() {
        let i = |target: &str, args: Option<&str>| Item { target: target.into(), args: args.map(Into::into), ..Default::default() };
        assert!(source(&i("C:\\p\\run.bat", None)).is_none());
        assert!(source(&i("C:\\Windows\\System32\\cmd.exe", Some("/k x"))).is_none());
        assert!(source(&i("https://x.y", None)).is_none());
        assert!(source(&i("C:\\Windows\\System32\\cmd.exe", None)).is_some());
        assert!(source(&i("shell:AppsFolder\\A!App", None)).is_some());
    }

    #[test]
    fn icon_survives_a_trip_through_ico() {
        crate::shell::init_com();
        let p = load("C:\\Windows\\explorer.exe", 40).unwrap();
        assert_eq!((p.w, p.h), (40, 40));
        assert!(p.data.chunks(4).any(|c| c[3] == 255) && p.data.chunks(4).any(|c| c[3] == 0));
        let f = std::env::temp_dir().join(format!("barstack-{}.ico", std::process::id()));
        std::fs::write(&f, ico(&[p]).unwrap()).unwrap();
        let q = load(f.to_str().unwrap(), 40);
        std::fs::remove_file(&f).unwrap();
        assert!(q.unwrap().data.chunks(4).any(|c| c[3] == 255));
    }
}
