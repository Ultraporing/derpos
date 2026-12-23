//! What programs wrote into the registry. The hive files of an installed Windows are never changed: writes and
//! deletions are kept here, in memory, for the run of the program and the processes it starts, and reads see them
//! over the hives. A key is named by its whole path, `HKLM\Software\...`.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// The most keys, values per key and bytes of names and data a run may keep.
const KEYS: usize = 1024;
const VALUES: usize = 1024;
const BYTES: usize = 4 << 20;

#[derive(Debug, PartialEq, Clone, Copy)]
pub(super) enum Full {
    Full,
}

type Entry = Option<(String, u32, Vec<u8>)>; // the value's name, type and data; None: deleted

#[derive(Default)]
struct Node {
    name: String,  // of the key itself, as it was written
    removed: bool, // the key is deleted
    hidden: bool,  // what the hive has here and below does not count any more
    values: BTreeMap<String, Entry>,
}

/// The values and subkeys a hive has for a key.
pub(super) type BaseValues = Vec<(String, u32, Vec<u8>)>;

#[derive(Default)]
pub(in crate::process) struct Overlay {
    keys: BTreeMap<String, Node>, // by the whole path in lower case
    bytes: usize,
}

fn lower(path: &str) -> String {
    path.to_lowercase()
}

/// The path of the key above, if there is one.
fn parent(path: &str) -> Option<&str> {
    path.rsplit_once('\\').map(|(above, _)| above)
}

impl Overlay {
    /// Does the hive still count at this path?
    pub(super) fn base_visible(&self, path: &str) -> bool {
        let mut path = lower(path);
        loop {
            if self.keys.get(&path).is_some_and(|n| n.hidden) {
                return false;
            }
            match parent(&path) {
                Some(above) => path = String::from(above),
                None => return true,
            }
        }
    }

    /// Is the key there? `in_base` says whether the hive has it.
    pub(super) fn exists(&self, path: &str, in_base: bool) -> bool {
        match self.keys.get(&lower(path)) {
            Some(node) => !node.removed,
            None => in_base && self.base_visible(path),
        }
    }

    fn node(&mut self, path: &str) -> Result<&mut Node, Full> {
        let key = lower(path);
        if !self.keys.contains_key(&key) {
            let name = path.rsplit('\\').next().unwrap_or(path);
            let cost = key.len() + name.len();
            if self.keys.len() >= KEYS || self.bytes + cost > BYTES {
                return Err(Full::Full);
            }
            self.bytes += cost;
            self.keys.insert(key.clone(), Node { name: name.into(), ..Node::default() });
        }
        self.keys.get_mut(&key).ok_or(Full::Full)
    }

    /// Makes the key and the ones above it that the overlay has deleted or never saw.
    pub(super) fn create(&mut self, path: &str) -> Result<(), Full> {
        let ends: Vec<usize> = path.match_indices('\\').map(|(i, _)| i).chain([path.len()]).collect();
        for end in ends.into_iter().skip(1) {
            self.node(&path[..end])?.removed = false;
        }
        Ok(())
    }

    pub(super) fn set(&mut self, path: &str, name: &str, kind: u32, data: Vec<u8>) -> Result<(), Full> {
        self.create(path)?;
        self.put(path, name, Some((name.into(), kind, data)))
    }

    /// Keeps a value or its deletion; both count against the limits, with their names.
    fn put(&mut self, path: &str, name: &str, entry: Entry) -> Result<(), Full> {
        let key = lower(name);
        let cost = entry_cost(&key, &entry);
        self.node(path)?;
        let bytes = self.bytes;
        let node = self.node(path)?;
        let old = node.values.get(&key).map(|e| entry_cost(&key, e));
        let after = bytes - old.unwrap_or(0) + cost;
        if (old.is_none() && node.values.len() >= VALUES) || after > BYTES {
            return Err(Full::Full);
        }
        node.values.insert(key, entry);
        self.bytes = after;
        Ok(())
    }

    pub(super) fn delete_value(&mut self, path: &str, name: &str) -> Result<(), Full> {
        self.put(path, name, None)
    }

    /// Deletes the key with everything below it.
    pub(super) fn delete_key(&mut self, path: &str) -> Result<(), Full> {
        let below = lower(path) + "\\";
        self.node(path)?;
        let gone: Vec<String> =
            self.keys.range(below.clone()..).map(|(k, _)| k).take_while(|k| k.starts_with(&below)).cloned().collect();
        for key in gone {
            if let Some(node) = self.keys.remove(&key) {
                self.bytes -= cost(&key, &node);
            }
        }
        let node = self.node(path)?;
        let freed: usize = node.values.iter().map(|(k, e)| entry_cost(k, e)).sum();
        node.values.clear();
        (node.removed, node.hidden) = (true, true);
        self.bytes -= freed;
        Ok(())
    }

    /// The values of a key: the hive's, without what was deleted, with what was written.
    pub(super) fn values(&self, path: &str, base: BaseValues) -> BaseValues {
        let visible = self.base_visible(path);
        let node = self.keys.get(&lower(path));
        if visible && node.is_none() {
            return base; // nothing was written here
        }
        let mut all: BaseValues = base.into_iter().filter(|_| visible).collect();
        if let Some(node) = node {
            for (key, entry) in &node.values {
                let at = all.iter().position(|(n, ..)| lower(n) == *key);
                match (at, entry) {
                    (Some(at), Some(value)) => all[at] = value.clone(),
                    (Some(at), None) => drop(all.remove(at)),
                    (None, Some(value)) => all.push(value.clone()),
                    (None, None) => {}
                }
            }
        }
        all
    }

    /// The names of a key's subkeys: the hive's, without what was deleted, with what was made.
    pub(super) fn subkeys(&self, path: &str, base: Vec<String>) -> Vec<String> {
        let below = lower(path) + "\\";
        let visible = self.base_visible(path);
        let written = self.keys.range(below.clone()..).next().is_some_and(|(k, _)| k.starts_with(&below));
        if visible && !written {
            return base;
        }
        let mut all: Vec<String> =
            base.into_iter().filter(|n| visible && self.exists(&alloc::format!("{path}\\{n}"), true)).collect();
        let made = self.keys.range(below.clone()..).take_while(|(k, _)| k.starts_with(&below));
        for (key, node) in made {
            let direct = !key[below.len()..].contains('\\');
            if direct && !node.removed && !all.iter().any(|n| lower(n) == key[below.len()..]) {
                all.push(node.name.clone());
            }
        }
        all
    }
}

/// What a value or its deletion counts against the limit.
fn entry_cost(key: &str, entry: &Entry) -> usize {
    64 + key.len() + entry.as_ref().map_or(0, |(name, _, data)| name.len() + data.len())
}

fn cost(key: &str, node: &Node) -> usize {
    let values: usize = node.values.iter().map(|(k, e)| entry_cost(k, e)).sum();
    key.len() + node.name.len() + values
}

pub(super) fn selftest() -> bool {
    let mut o = Overlay::default();
    let base = || alloc::vec![(String::from("Old"), 4, alloc::vec![1u8, 0, 0, 0])];
    let made = o.set("HKCU\\Soft\\App", "New", 4, alloc::vec![2, 0, 0, 0]).is_ok()
        && o.delete_value("HKCU\\Soft\\App", "OLD").is_ok()
        && o.values("hkcu\\soft\\app", base()).iter().map(|v| v.0.as_str()).eq(["New"])
        && o.subkeys("HKCU\\Soft", Vec::new()) == ["App"];
    let gone = o.delete_key("HKCU\\Soft").is_ok()
        && !o.exists("HKCU\\Soft\\App", true)
        && !o.exists("HKCU\\Soft\\Other", true)
        && o.subkeys("HKCU", alloc::vec![String::from("Soft"), String::from("Else")]) == ["Else"];
    let again = o.create("HKCU\\Soft\\App").is_ok()
        && o.exists("HKCU\\Soft\\App", true)
        && !o.exists("HKCU\\Soft\\Other", true)
        && o.values("HKCU\\Soft\\App", base()).is_empty();
    let full = o.set("HKCU\\Big", "a", 3, alloc::vec![0; BYTES]) == Err(Full::Full);
    made && gone && again && full
}
