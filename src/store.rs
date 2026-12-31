//! The config file: groups of launchable items. The CLI and the app both change it through `update`,
//! which holds a file lock around read-modify-write, so an agent and a drag in the UI cannot lose each other's work.
use crate::Res;
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use windows::{Win32::Globalization::*, core::HSTRING};

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub groups: Vec<Group>,
    /// Open a group by resting the pointer on it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hover: bool,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub items: Vec<Item>,
}

/// Item ids are unique across all groups, so an item can be named without its group.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub admin: bool,
}

/// `BARSTACK_HOME` points a second, isolated instance at another folder (used by tests).
pub fn home() -> PathBuf {
    std::env::var_os("BARSTACK_HOME").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("APPDATA").expect("APPDATA is not set")).join("BarStack")
    })
}

pub fn config_path() -> PathBuf {
    home().join("config.json")
}

pub fn load() -> Res<Config> {
    let path = config_path();
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display()).into()),
    };
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{} is not valid: {e}\nfix: correct the file, or restore config.json.bak", path.display()).into())
}

pub fn update<T>(change: impl FnOnce(&mut Config) -> Res<T>) -> Res<T> {
    fs::create_dir_all(home())?;
    let lock = fs::File::create(home().join("config.lock"))?;
    lock.lock()?;
    let old = load()?;
    let mut cfg = old.clone();
    let out = change(&mut cfg)?;
    if cfg != old {
        let path = config_path();
        let tmp = home().join("config.json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(&cfg)?)?;
        if path.exists() {
            fs::copy(&path, home().join("config.json.bak"))?;
        }
        fs::rename(&tmp, &path)?;
    }
    Ok(out)
}

/// "Công việc" -> "cong-viec"
pub fn slug(name: &str) -> String {
    let wide = HSTRING::from(name);
    let mut buf = vec![0u16; wide.len() * 4 + 8];
    let n = unsafe { NormalizeString(NormalizationD, &wide, Some(&mut buf)) }.max(0) as usize;
    let mut out = String::new();
    for c in String::from_utf16_lossy(&buf[..n]).to_lowercase().chars() {
        match c {
            'đ' => out.push('d'),
            '\u{300}'..='\u{36f}' => {}
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ if !out.is_empty() && !out.ends_with('-') => out.push('-'),
            _ => {}
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "x".into() } else { out.into() }
}

fn unique(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = slug(name);
    if !taken(&base) {
        return base;
    }
    (2..).map(|n| format!("{base}-{n}")).find(|s| !taken(s)).unwrap()
}

impl Config {
    pub fn group(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn item(&self, id: &str) -> Option<&Item> {
        self.groups.iter().flat_map(|g| &g.items).find(|i| i.id == id)
    }

    /// Accepts the id or the display name.
    pub fn group_mut(&mut self, key: &str) -> Res<&mut Group> {
        let ids: Vec<_> = self.groups.iter().map(|g| g.id.clone()).collect();
        match self.groups.iter_mut().find(|g| g.id == key || g.name.to_lowercase() == key.to_lowercase()) {
            Some(g) => Ok(g),
            None => Err(format!("no group \"{key}\"\nfix: use one of [{}], or barstack group add \"{key}\"", ids.join(", ")).into()),
        }
    }

    pub fn item_mut(&mut self, id: &str) -> Res<&mut Item> {
        self.groups
            .iter_mut()
            .flat_map(|g| &mut g.items)
            .find(|i| i.id == id)
            .ok_or_else(|| format!("no item \"{id}\"\nfix: barstack ls").into())
    }

    pub fn add_group(&mut self, name: &str) -> String {
        let id = unique(name, |s| self.group(s).is_some());
        self.groups.push(Group { id: id.clone(), name: name.into(), ..Default::default() });
        id
    }

    /// Adding the same name to the same group again updates that item in place. Returns (id, true if new).
    pub fn put_item(&mut self, group: &str, mut item: Item) -> Res<(String, bool)> {
        let fresh = unique(&item.name, |s| self.item(s).is_some());
        let g = self.group_mut(group)?;
        if let Some(old) = g.items.iter_mut().find(|i| i.name == item.name) {
            item.id = old.id.clone();
            *old = item;
            return Ok((old.id.clone(), false));
        }
        item.id = fresh.clone();
        g.items.push(item);
        Ok((fresh, true))
    }

    pub fn remove_item(&mut self, id: &str) -> Res<Item> {
        self.item_mut(id)?;
        let g = self.groups.iter_mut().find(|g| g.items.iter().any(|i| i.id == id)).unwrap();
        let at = g.items.iter().position(|i| i.id == id).unwrap();
        Ok(g.items.remove(at))
    }

    /// `at` is the final position in the target group; past the end means last.
    pub fn move_item(&mut self, id: &str, group: &str, at: usize) -> Res<()> {
        self.group_mut(group)?;
        let item = self.remove_item(id)?;
        let g = self.group_mut(group)?;
        g.items.insert(at.min(g.items.len()), item);
        Ok(())
    }

    /// `at` is the final position on the taskbar; past the end means last.
    pub fn move_group(&mut self, id: &str, at: usize) -> Res<()> {
        let id = self.group_mut(id)?.id.clone();
        let from = self.groups.iter().position(|g| g.id == id).unwrap();
        let g = self.groups.remove(from);
        self.groups.insert(at.min(self.groups.len()), g);
        Ok(())
    }

    pub fn remove_group(&mut self, id: &str) -> Res<()> {
        let id = self.group_mut(id)?.id.clone();
        self.groups.retain(|g| g.id != id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> Item {
        Item { name: name.into(), target: "C:\\a.exe".into(), ..Default::default() }
    }

    fn ids(c: &Config, g: &str) -> Vec<String> {
        c.group(g).unwrap().items.iter().map(|i| i.id.clone()).collect()
    }

    #[test]
    fn slugs_are_ascii_and_unique() {
        assert_eq!(slug("Công việc Đang làm!"), "cong-viec-dang-lam");
        assert_eq!(slug("日本"), "x");
        let mut c = Config::default();
        assert_eq!((c.add_group("Web"), c.add_group("web")), ("web".into(), "web-2".into()));
    }

    #[test]
    fn same_name_updates_in_place_but_other_group_gets_its_own_id() {
        let mut c = Config::default();
        c.add_group("a");
        c.add_group("b");
        assert_eq!(c.put_item("a", item("X")).unwrap(), ("x".into(), true));
        c.put_item("a", item("Y")).unwrap();
        let changed = Item { args: Some("-v".into()), ..item("X") };
        assert_eq!(c.put_item("a", changed).unwrap(), ("x".into(), false));
        assert_eq!(ids(&c, "a"), ["x", "y"]);
        assert_eq!(c.item("x").unwrap().args.as_deref(), Some("-v"));
        assert_eq!(c.put_item("b", item("X")).unwrap(), ("x-2".into(), true));
    }

    #[test]
    fn groups_move_to_their_final_position() {
        let mut c = Config::default();
        for n in ["a", "b", "c"] {
            c.add_group(n);
        }
        c.move_group("a", 2).unwrap();
        c.move_group("c", 0).unwrap();
        assert_eq!(c.groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
        assert!(c.move_group("nope", 0).is_err() && c.groups.len() == 3);
    }

    #[test]
    fn move_uses_final_position_and_failure_loses_nothing() {
        let mut c = Config::default();
        c.add_group("a");
        c.add_group("b");
        for n in ["1", "2", "3"] {
            c.put_item("a", item(n)).unwrap();
        }
        c.move_item("1", "a", 2).unwrap();
        assert_eq!(ids(&c, "a"), ["2", "3", "1"]);
        c.move_item("3", "b", 99).unwrap();
        assert_eq!((ids(&c, "a"), ids(&c, "b")), (vec!["2".into(), "1".into()], vec!["3".into()]));
        assert!(c.move_item("2", "nope", 0).is_err());
        assert_eq!(ids(&c, "a"), ["2", "1"]);
    }
}
