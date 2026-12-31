//! CLI for agents and scripts. It only edits the config; the running app sees the change by itself.
use barstack::{
    Res,
    app::{self, Command as App},
    shell,
    store::{self, Item},
};
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "barstack", version, about = "Groups of launchable entries on the Windows taskbar", arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List groups and their items
    Ls {
        group: Option<String>,
        /// Full config as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show every field of one item
    Show { item: String },
    /// Add an entry; the same name in the same group is updated, so it is safe to repeat
    #[command(after_help = "Examples:\n  barstack add dev \"D:\\out\\app.exe\" --name \"My app\" --create\n  barstack add dev --run \"npm run dev\" --cwd \"E:\\proj\" --name \"Proj: dev\"\n  barstack add web https://github.com --name GitHub\n  barstack add chat \"shell:AppsFolder\\<AppID from Get-StartApps>\" --name WhatsApp")]
    Add {
        /// Group id or name
        group: String,
        /// File, folder, .lnk (copied, not linked), program on PATH, URL, or shell:AppsFolder\<AppID>
        #[arg(required_unless_present = "run", conflicts_with = "run")]
        target: Option<String>,
        /// Shell command to run in a terminal that stays open (needs --name; folder defaults to the current one)
        #[arg(long, requires = "name")]
        run: Option<String>,
        /// Create the group if it does not exist
        #[arg(long)]
        create: bool,
        #[command(flatten)]
        fields: Fields,
    },
    /// Change fields of an item; an empty value clears --args, --cwd or --icon
    Set {
        item: String,
        #[arg(long)]
        target: Option<String>,
        #[command(flatten)]
        fields: Fields,
    },
    /// Move an item to a group, or to another place in its own group
    Mv {
        item: String,
        group: String,
        /// Position from 1; default: last
        #[arg(long)]
        at: Option<usize>,
    },
    /// Remove items (the programs themselves are not touched)
    Rm {
        #[arg(required = true)]
        items: Vec<String>,
    },
    /// Create, change or remove groups
    #[command(subcommand)]
    Group(GroupCmd),
    /// List the shortcuts pinned to the taskbar; pass their .lnk path to `add` to take them over
    Pins,
    /// Start an item, or switch to its window; with --all, every item of a group that is not running yet
    Launch {
        /// Item id, or group with --all
        id: String,
        #[arg(long)]
        all: bool,
    },
    /// Turn "open by resting the pointer on a group" on or off
    Hover {
        #[arg(value_parser = clap::builder::BoolishValueParser::new())]
        on: bool,
    },
    /// Pop up a group
    Open { group: String },
    /// Open the window that shows all groups
    Manage,
    /// Start the app in the background
    Start,
    /// Stop the app; the groups leave the taskbar until it starts again
    Stop,
    /// Start with Windows and add a Start menu shortcut
    Setup {
        /// Undo it
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Subcommand)]
enum GroupCmd {
    /// Create a group
    Add {
        name: String,
        /// .ico, .png, or "file.exe,index"; default: made from the first four items
        #[arg(long)]
        icon: Option<String>,
    },
    /// Rename a group or change its icon (empty clears it); the id never changes
    Set {
        group: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        icon: Option<String>,
    },
    /// Move a group to another place on the taskbar
    Mv {
        group: String,
        /// Position from 1, left to right
        #[arg(long)]
        at: usize,
    },
    /// Remove a group
    Rm {
        group: String,
        /// Needed when the group is not empty
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
struct Fields {
    #[arg(long)]
    name: Option<String>,
    /// Arguments for the target, as one string
    #[arg(long, allow_hyphen_values = true)]
    args: Option<String>,
    /// Working folder; default: the target's own folder
    #[arg(long)]
    cwd: Option<String>,
    /// .ico, .png, or "file.exe,index"
    #[arg(long)]
    icon: Option<String>,
    /// Always run as administrator
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    admin: Option<bool>,
}

fn file(path: &str) -> Res<String> {
    let abs = std::path::absolute(shell::expand(path))?;
    if !abs.exists() {
        return Err(format!("not found: {}\nfix: pass an existing path", abs.display()).into());
    }
    Ok(abs.to_string_lossy().into())
}

fn icon(value: String) -> Res<Option<String>> {
    if value.is_empty() {
        return Ok(None);
    }
    match value.rsplit_once(',').filter(|(_, i)| i.trim().parse::<i32>().is_ok()) {
        Some((f, i)) => Ok(Some(format!("{},{}", file(f)?, i.trim()))),
        None => file(&value).map(Some),
    }
}

impl Fields {
    fn apply(self, item: &mut Item) -> Res<()> {
        if let Some(v) = self.name {
            if v.trim().is_empty() {
                return Err("empty --name\nfix: give the item a name".into());
            }
            item.name = v;
        }
        if let Some(v) = self.args {
            item.args = (!v.is_empty()).then_some(v);
        }
        if let Some(v) = self.cwd {
            item.cwd = if v.is_empty() { None } else { Some(file(&v)?) };
        }
        if let Some(v) = self.icon {
            item.icon = icon(v)?;
        }
        if let Some(v) = self.admin {
            item.admin = v;
        }
        Ok(())
    }
}

fn state() -> &'static str {
    if app::running().is_some() { "running" } else { "not running (barstack start)" }
}

fn line(i: &Item) -> String {
    let args = i.args.as_deref().unwrap_or_default();
    let short: String = args.chars().take(60).collect();
    format!("{}\t{}\t{}{}{short}", i.id, i.name, i.target, if args.is_empty() { "" } else { " " })
}

fn run(cmd: Cmd) -> Res<()> {
    match cmd {
        Cmd::Ls { json: true, group } => {
            let mut cfg = store::load()?;
            if let Some(g) = group {
                let id = cfg.group_mut(&g)?.id.clone();
                cfg.groups.retain(|g| g.id == id);
            }
            println!("{}", serde_json::to_string(&cfg)?);
        }
        Cmd::Ls { group, .. } => {
            let mut cfg = store::load()?;
            if let Some(g) = group {
                let id = cfg.group_mut(&g)?.id.clone();
                cfg.groups.retain(|g| g.id == id);
            }
            for g in &cfg.groups {
                println!("[{}] {} ({} items)", g.id, g.name, g.items.len());
                g.items.iter().for_each(|i| println!("{}", line(i)));
            }
            let items: usize = cfg.groups.iter().map(|g| g.items.len()).sum();
            println!("{} groups, {items} items; app {}", cfg.groups.len(), state());
        }
        Cmd::Show { item } => println!("{}", serde_json::to_string_pretty(store::load()?.item_mut(&item)?)?),
        Cmd::Add { group, target, run, create, fields } => {
            let mut item = match (&target, run) {
                (Some(t), _) => shell::resolve_target(t)?,
                (None, run) => Item {
                    target: shell::resolve_target("cmd.exe")?.target,
                    args: Some(format!("/s /k \"{}\"", run.unwrap_or_default())),
                    cwd: Some(file(".")?),
                    ..Default::default()
                },
            };
            fields.apply(&mut item)?;
            let (id, group, new) = store::update(|c| {
                let group = match c.group_mut(&group) {
                    Ok(g) => g.id.clone(),
                    Err(_) if create => c.add_group(&group),
                    Err(e) => return Err(format!("{e} (or add --create)").into()),
                };
                let (id, new) = c.put_item(&group, item)?;
                Ok((id, group, new))
            })?;
            println!("{} {id} in {group}; app {}", if new { "added" } else { "updated" }, state());
        }
        Cmd::Set { item, target, fields } => {
            let target = target.map(|t| shell::resolve_target(&t)).transpose()?;
            store::update(|c| {
                let i = c.item_mut(&item)?;
                if let Some(t) = target {
                    i.target = t.target;
                }
                fields.apply(i)
            })?;
            println!("updated {item}");
        }
        Cmd::Mv { item, group, at } => {
            let at = at.map_or(usize::MAX, |n| n.saturating_sub(1));
            let place = store::update(|c| {
                let id = c.group_mut(&group)?.id.clone();
                c.move_item(&item, &id, at)?;
                Ok(format!("{id} #{}", c.group(&id).unwrap().items.iter().position(|i| i.id == item).unwrap() + 1))
            })?;
            println!("moved {item} to {place}");
        }
        Cmd::Rm { items } => {
            store::update(|c| items.iter().try_for_each(|i| c.remove_item(i).map(|_| ())))?;
            println!("removed {}", items.join(", "));
        }
        Cmd::Group(GroupCmd::Add { name, icon: i }) => {
            if name.trim().is_empty() {
                return Err("empty name\nfix: give the group a name".into());
            }
            let i = icon(i.unwrap_or_default())?;
            let id = store::update(|c| {
                if let Some(g) = c.groups.iter().find(|g| g.name == name) {
                    return Err(format!("group \"{name}\" already exists as {}\nfix: use it, or group set {0}", g.id).into());
                }
                let id = c.add_group(&name);
                c.group_mut(&id)?.icon = i;
                Ok(id)
            })?;
            println!("created {id}; app {}", state());
        }
        Cmd::Group(GroupCmd::Set { group, name, icon: i }) => {
            let i = i.map(icon).transpose()?;
            let id = store::update(|c| {
                let g = c.group_mut(&group)?;
                if let Some(n) = name {
                    if n.trim().is_empty() {
                        return Err("empty --name\nfix: give the group a name".into());
                    }
                    g.name = n;
                }
                if let Some(i) = i {
                    g.icon = i;
                }
                Ok(g.id.clone())
            })?;
            println!("updated {id}");
        }
        Cmd::Group(GroupCmd::Mv { group, at }) => {
            let order = store::update(|c| {
                c.move_group(&group, at.saturating_sub(1))?;
                Ok(c.groups.iter().map(|g| g.id.clone()).collect::<Vec<_>>())
            })?;
            println!("order: {}", order.join(", "));
        }
        Cmd::Launch { id, all: true } => {
            let id = store::load()?.group_mut(&id)?.id.clone();
            tell(App::LaunchAll(id))?;
        }
        Cmd::Launch { id, .. } => {
            store::load()?.item_mut(&id)?;
            tell(App::Launch(id))?;
        }
        Cmd::Hover { on } => {
            store::update(|c| Ok(c.hover = on))?;
            println!("hover {}", if on { "on" } else { "off" });
        }
        Cmd::Group(GroupCmd::Rm { group, yes }) => {
            let n = store::update(|c| {
                let n = c.group_mut(&group)?.items.len();
                if n > 0 && !yes {
                    return Err(format!("group \"{group}\" still has {n} items\nfix: add --yes to remove them with it").into());
                }
                c.remove_group(&group)?;
                Ok(n)
            })?;
            println!("removed group {group} with {n} items");
        }
        Cmd::Pins => {
            let pins = shell::pins();
            for (path, i) in &pins {
                println!("{}\t{}", path.file_name().unwrap_or_default().to_string_lossy(), i.target);
            }
            println!("{} pins in {}; Store apps are not files: Get-StartApps lists them", pins.len(), shell::pins_dir().display());
        }
        Cmd::Open { group } => {
            let id = store::load()?.group_mut(&group)?.id.clone();
            tell(App::Open(id))?;
        }
        Cmd::Manage => tell(App::Manage)?,
        Cmd::Stop => println!("{}", if app::send(&App::Quit) { "stopped" } else { "was not running" }),
        Cmd::Start => {
            start()?;
            println!("running");
        }
        Cmd::Setup { remove: true } => {
            shell::unsetup()?;
            println!("removed the start-up entry and the Start menu shortcut");
        }
        Cmd::Setup { .. } => {
            shell::setup()?;
            start()?;
            println!("starts with Windows; Start menu shortcut added; app running");
        }
    }
    Ok(())
}

fn tell(cmd: App) -> Res<()> {
    start()?;
    if app::send(&cmd) { Ok(()) } else { Err("BarStack does not answer\nfix: barstack stop, then barstack start".into()) }
}

/// Started by Explorer, not by us: the app must outlive an agent's shell and must not inherit its environment.
fn start() -> Res<()> {
    if app::running().is_some() {
        return Ok(());
    }
    let exe = shell::app_exe();
    if !exe.exists() {
        return Err(format!("{} is missing\nfix: cargo install --path <BarStack repo>", exe.display()).into());
    }
    std::process::Command::new("explorer.exe").arg(&exe).spawn()?;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if app::running().is_some() {
            return Ok(());
        }
    }
    Err(format!("BarStack did not start\nfix: run \"{}\" to see its message", exe.display()).into())
}

fn main() {
    shell::init_com();
    if let Err(e) = run(Cli::parse().cmd) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
