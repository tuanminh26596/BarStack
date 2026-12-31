//! Development checks without showing a window.
//!   cargo run --release --example dev -- shot <out folder>    popup, manager and taskbar icons as PNG, both themes
//!   cargo run --release --example dev -- icon <file.ico>      redraws assets/barstack.ico
//!   cargo run --release --example dev -- bench hw|warp        start-up cost, time per frame, memory
use barstack::{Res, gfx::*, icons, shell, store, view::*, worker::*};
use std::{collections::HashMap, time::Instant};
use windows::{Win32::{Graphics::Direct3D::*, System::{ProcessStatus::*, Threading::*}, UI::WindowsAndMessaging::*}, core::*};

fn main() -> Res<()> {
    let args: Vec<_> = std::env::args().collect();
    shell::init_com();
    if args[1] == "icon" {
        let gfx = Gfx::new(D3D_DRIVER_TYPE_WARP)?;
        let draw = |px: u32| {
            gfx.offscreen(px, px, px as f32 / 32.0, |g| {
                g.fill(R::new(1.0, 1.0, 30.0, 30.0), 7.0, Color(0x2B2F3A, 1.0));
                for (i, c) in [0x5B9DF0, 0x46B39A, 0xF0A045, 0xE0607E].into_iter().enumerate() {
                    g.fill(R::new(6.0 + (i % 2) as f32 * 11.0, 6.0 + (i / 2) as f32 * 11.0, 9.0, 9.0), 2.5, Color(c, 1.0));
                }
            })
        };
        let images = [16, 20, 24, 32, 40, 48, 64, 256].into_iter().map(draw).collect::<Result<Vec<_>>>()?;
        return Ok(std::fs::write(&args[2], icons::ico(&images)?)?);
    }
    let cfg = store::load()?;
    let px = 40;
    let loaded = Seen::default().run(&Job { groups: cfg.groups.clone(), px, strip_px: vec![24, 48] });
    if args[1] == "bench" {
        return bench(&args[2], &cfg, loaded);
    }
    let gfx = Gfx::new(D3D_DRIVER_TYPE_WARP)?;
    let bitmaps: HashMap<_, _> = loaded.icons.iter().map(|(k, p)| (k.clone(), p.as_ref().and_then(|p| gfx.bitmap(p).ok()))).collect();
    let save = |name: &str, w: f32, h: f32, k: f32, s: &Scene| -> Res<()> {
        let p = gfx.offscreen((w * k) as u32, (h * k) as u32, k, |g| {
            g.fill(R::new(0.0, 0.0, w, h), 0.0, Color(if s.theme.dark { 0x3B4A5E } else { 0xB9C6D6 }, 1.0));
            draw(g, s)
        })?;
        Ok(std::fs::write(format!("{}/{name}.png", args[2]), icons::png(&p)?)?)
    };
    let glide = HashMap::new();
    // Pretend that the first item of every group is running.
    let running: HashMap<_, _> = cfg.groups.iter().filter_map(|g| Some((g.items.first()?.id.clone(), 1))).collect();
    for dark in [true, false] {
        let theme = Theme::new(dark, 0x4CA0E0);
        let tag = if dark { "dark" } else { "light" };
        for g in &cfg.groups {
            let l = layout(Mode::Popup, 0.0, &[g.items.len()]);
            let s = Scene { mode: Mode::Popup, groups: std::slice::from_ref(g), layout: &l, theme, hover: Hit::Tile(0, 1), pressed: false, focus: None, glide: &glide, drag: None, scroll: 0.0, view_h: l.h, icons: &bitmaps, running: &running, drop: None };
            save(&format!("popup-{}-{tag}", g.id), l.w + 2.0 * MARGIN, l.h + 2.0 * MARGIN, 1.0, &s)?;
        }
        let counts: Vec<_> = cfg.groups.iter().map(|g| g.items.len()).collect();
        let l = layout(Mode::Manager, 764.0, &counts);
        let id = cfg.groups[0].items[1].id.clone();
        let s = Scene { mode: Mode::Manager, groups: &cfg.groups, layout: &l, theme, hover: Hit::NewGroup, pressed: false, focus: None, glide: &glide, drag: Some((&id, 300.0, 120.0)), scroll: 0.0, view_h: l.h.min(600.0), icons: &bitmaps, running: &running, drop: None };
        save(&format!("manager-{tag}"), 764.0, l.h.min(600.0), 1.0, &s)?;
    }
    // The strip as it sits on the taskbar: at 100% and 200%, dark and light, with every state of a button.
    for (px, light) in [(24u32, false), (48, false), (24, true)] {
        let k = px as f32 / barstack::strip::ICON;
        let cell = 44.0 * k;
        let looks: Vec<_> = (0..=cfg.groups.len())
            .map(|i| {
                let icon = cfg.groups.get(i).and_then(|g| loaded.taskbar.get(&g.id)?.get(&px)).map(|p| &**p);
                barstack::strip::Look { x: i as f32 * cell, glow: if i == 1 { 1.0 } else { 0.0 }, pressed: false, icon, more: i == cfg.groups.len() }
            })
            .collect();
        let (w, h) = ((looks.len() as f32 * cell) as i32, (48.0 * k) as i32);
        let mut buf = vec![0u32; (w * h) as usize];
        barstack::strip::paint(&mut buf, w, h, k, light, &looks);
        let back = if light { 0xE6u8 } else { 0x20 };
        let data = buf.iter().flat_map(|p| {
            let [b, g, r, a] = p.to_le_bytes();
            [b, g, r].map(|c| (c as u16 + back as u16 * (255 - a as u16) / 255).min(255) as u8).into_iter().chain([255])
        });
        let p = icons::Pixels { w: w as u32, h: h as u32, data: data.collect() };
        std::fs::write(format!("{}/strip-{px}-{}.png", args[2], if light { "light" } else { "dark" }), icons::png(&p)?)?;
    }
    Ok(())
}

fn memory() -> String {
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    let n = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as _, n).unwrap() };
    format!("private {:.1} MB, working set {:.1} MB", m.PrivateUsage as f64 / 1048576.0, m.WorkingSetSize as f64 / 1048576.0)
}

fn bench(which: &str, cfg: &store::Config, loaded: Loaded) -> Res<()> {
    println!("before device: {}", memory());
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    let hwnd = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!("bench"), WS_POPUP, 0, 0, 10, 10, None, None, None, None)? };
    let driver = if which == "warp" { D3D_DRIVER_TYPE_WARP } else { D3D_DRIVER_TYPE_HARDWARE };
    let g = cfg.groups.iter().max_by_key(|g| g.items.len()).unwrap();
    let l = layout(Mode::Popup, 0.0, &[g.items.len()]);
    let (w, h) = ((l.w + 2.0 * MARGIN) as u32, (l.h + 2.0 * MARGIN) as u32);
    for round in ["cold", "warm"] {
        let t = Instant::now();
        let gfx = Gfx::new(driver)?;
        let made = ms(t);
        let bitmaps: HashMap<_, _> = loaded.icons.iter().map(|(k, p)| (k.clone(), p.as_ref().and_then(|p| gfx.bitmap(p).ok()))).collect();
        let mut surface = gfx.surface(hwnd, w, h)?;
        let mut glide = HashMap::new();
        let running = HashMap::new();
        let mut frame = |i: usize, vsync: bool| -> Result<f64> {
            for (it, r) in g.items.iter().zip(&l.secs[0].tiles) {
                glide.insert(it.id.clone(), Glide { x: r.x + (i % 7) as f32, y: r.y, glow: 0.5 });
            }
            let s = Scene { mode: Mode::Popup, groups: std::slice::from_ref(g), layout: &l, theme: Theme::new(true, 0), hover: Hit::None, pressed: false, focus: None, glide: &glide, drag: Some((&g.items[0].id, i as f32, 30.0)), scroll: 0.0, view_h: l.h, icons: &bitmaps, running: &running, drop: None };
            let t = Instant::now();
            gfx.render(&mut surface, w, h, 1.0, vsync, |g| draw(g, &s))?;
            Ok(ms(t))
        };
        let first = frame(0, false)?;
        println!("{which} {round}: device {made:.1} ms, everything to first frame {:.1} ms (frame {first:.1})", ms(t));
        if round == "warm" {
            let mut v = (0..300).map(|i| frame(i, false)).collect::<Result<Vec<_>>>()?;
            v.sort_by(f64::total_cmp);
            println!("{}x{h}, {} items, 300 frames unpaced: median {:.2} ms, p99 {:.2} ms, max {:.2} ms", w, g.items.len(), v[150], v[297], v[299]);
            let mut gaps = vec![];
            let mut last = Instant::now();
            for i in 0..500 {
                frame(i, true)?;
                gaps.push(ms(last));
                last = Instant::now();
            }
            gaps.drain(..10);
            let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
            gaps.sort_by(f64::total_cmp);
            println!("500 frames on the monitor's clock: {:.0} fps, median {:.2} ms, p99 {:.2} ms, max {:.2} ms", 1000.0 / mean, gaps[245], gaps[485], gaps[489]);
            println!("in use: {}", memory());
        }
    }
    println!("after release: {}", memory());
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX)? };
    println!("at rest: {}", memory());
    Ok(())
}
