//! Slow work off the UI thread: loading icons, drawing the taskbar icon of each group.
use crate::{Res, gfx::Gfx, icons::{self, Pixels}, shell, store::{self, Group, Item}, view};
use std::{
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::{Arc, mpsc::{Receiver, Sender, channel}},
    time::SystemTime,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

pub struct Job {
    pub groups: Vec<Group>,
    /// Icon size in pixels for the sharpest monitor.
    pub px: u32,
    /// Sizes of the taskbar buttons' pictures, one per monitor scale.
    pub strip_px: Vec<u32>,
}

#[derive(Default)]
pub struct Loaded {
    /// Only what is new or changed since the last job.
    pub icons: Vec<(String, Option<Pixels>)>,
    /// By group id, then size.
    pub taskbar: HashMap<String, HashMap<u32, Arc<Pixels>>>,
}

pub fn start(done: impl Fn() + Send + 'static) -> (Sender<Job>, Receiver<Loaded>) {
    let (tx, jobs) = channel::<Job>();
    let (out, rx) = channel();
    std::thread::spawn(move || {
        shell::init_com();
        let mut seen = Seen::default();
        while let Ok(mut job) = jobs.recv() {
            while let Ok(newer) = jobs.try_recv() {
                job = newer;
            }
            if out.send(seen.run(&job)).is_err() {
                return;
            }
            done();
        }
    });
    (tx, rx)
}

#[derive(Default)]
pub struct Seen {
    px: u32,
    stamps: HashMap<String, Option<SystemTime>>,
}

fn stamp(source: &str) -> Option<SystemTime> {
    let file = source.rsplit_once(',').filter(|(_, i)| i.parse::<i32>().is_ok()).map_or(source, |(f, _)| f);
    std::fs::metadata(shell::expand(file)).and_then(|m| m.modified()).ok()
}

impl Seen {
    pub fn run(&mut self, job: &Job) -> Loaded {
        if self.px != job.px {
            *self = Seen { px: job.px, stamps: HashMap::new() };
        }
        let mut out = Loaded::default();
        let sources: HashSet<String> =
            job.groups.iter().flat_map(|g| g.icon.clone().into_iter().chain(g.items.iter().filter_map(icons::source))).collect();
        for s in sources {
            let now = stamp(&s);
            if self.stamps.get(&s) != Some(&now) {
                out.icons.push((s.clone(), icons::load(&s, job.px).ok()));
                self.stamps.insert(s, now);
            }
        }
        let dir = store::home().join("icons");
        let _ = std::fs::create_dir_all(&dir);
        let mut used: Vec<PathBuf> = vec![];
        for g in &job.groups {
            let path = dir.join(format!("{}-{:016x}.ico", g.id, picture_key(g)));
            if path.exists() || group_ico(g).and_then(|d| Ok(std::fs::write(&path, d)?)).is_ok() {
                let file = path.to_string_lossy();
                let sizes = job.strip_px.iter().filter_map(|px| Some((*px, Arc::new(icons::load(&file, *px).ok()?))));
                out.taskbar.insert(g.id.clone(), sizes.collect());
                used.push(path);
            }
        }
        for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if !used.contains(&f.path()) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        out
    }
}

/// Changes whenever the group's taskbar picture would, so the file name doubles as a cache key.
fn picture_key(g: &Group) -> u64 {
    let mut h = DefaultHasher::new();
    let mut add = |s: Option<String>| (s.as_deref().map(stamp), s).hash(&mut h);
    match &g.icon {
        Some(i) => add(Some(i.clone())),
        None => g.items.iter().take(4).for_each(|i| match icons::source(i) {
            Some(s) => add(Some(s)),
            None => add(Some(format!("letters:{}", i.name))),
        }),
    }
    h.finish()
}

fn group_ico(g: &Group) -> Res<Vec<u8>> {
    let gfx = Gfx::new(D3D_DRIVER_TYPE_WARP)?;
    let load = |s: &str| icons::load(s, 256).ok().and_then(|p| gfx.bitmap(&p).ok());
    let own = g.icon.as_deref().and_then(load);
    let shown: Vec<&Item> = g.items.iter().take(4).collect();
    let bitmaps: HashMap<_, _> = shown.iter().filter_map(|i| icons::source(i)).map(|s| (s.clone(), load(&s))).collect();
    let images = [16u32, 20, 24, 32, 40, 48, 64, 256]
        .map(|px| gfx.offscreen(px, px, 1.0, |g2| view::draw_group_icon(g2, g, own.as_ref(), &bitmaps, px as f32)));
    icons::ico(&images.into_iter().collect::<Result<Vec<_>, _>>()?)
}
