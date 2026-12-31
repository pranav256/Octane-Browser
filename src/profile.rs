use crate::engine::{HOME, navigation_allowed, web_url};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const MAX_TABS: usize = 256;
pub const LIBRARY_LIMIT: usize = 2000;
const MAX_PROFILE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub search: String,
    pub assistant: bool,
    pub protection: bool,
    pub memory_saver: bool,
    pub show_recent: bool,
    pub block_autoplay: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            search: "duckduckgo".into(),
            assistant: true,
            protection: true,
            memory_saver: true,
            show_recent: true,
            block_autoplay: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Page {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub visited_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tab {
    pub id: u64,
    pub url: String,
    pub title: String,
    pub space: usize,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub version: u32,
    pub tabs: Vec<Tab>,
    pub active: u64,
    pub spaces: Vec<String>,
    pub space: usize,
    pub history: Vec<Page>,
    pub bookmarks: Vec<Page>,
    pub next_id: u64,
    pub closed_tabs: Vec<Tab>,
    pub settings: Settings,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            version: 1,
            tabs: vec![Tab {
                id: 1,
                url: HOME.into(),
                title: "New tab".into(),
                space: 0,
                pinned: false,
            }],
            active: 1,
            spaces: vec!["Personal".into(), "Work".into()],
            space: 0,
            history: vec![],
            bookmarks: vec![],
            next_id: 2,
            closed_tabs: vec![],
            settings: Settings::default(),
        }
    }
}

pub fn directory() -> Result<PathBuf, String> {
    directory_from_environment(|name| std::env::var_os(name))
}

fn directory_from_environment(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<PathBuf, String> {
    if let Some(path) = get("VOLTEIA_PROFILE_DIR").or_else(|| get("OCTANE_PROFILE_DIR")) {
        return Ok(PathBuf::from(path));
    }
    let root = get("LOCALAPPDATA")
        .or_else(|| get("HOME"))
        .unwrap_or_else(|| ".".into());
    default_directory(Path::new(&root))
}

fn default_directory(root: &Path) -> Result<PathBuf, String> {
    let directory = root.join("Volteia");
    let legacy = root.join("OctaneBrowser");
    if directory.try_exists().map_err(|e| e.to_string())?
        || !legacy.try_exists().map_err(|e| e.to_string())?
    {
        return Ok(directory);
    }
    if fs::symlink_metadata(&legacy)
        .map_err(|e| e.to_string())?
        .file_type()
        .is_symlink()
    {
        return Err(
            "The legacy profile is linked. Set VOLTEIA_PROFILE_DIR to use it explicitly.".into(),
        );
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(legacy.join("instance.lock"))
        .map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|_| "Close the legacy browser before migrating its profile.")?;
    Profile::load(&legacy, &legacy)?;
    let temporary = root.join(format!(".Volteia-migration-{:016x}", rand::random::<u64>()));
    fs::create_dir(&temporary).map_err(|e| e.to_string())?;
    // Windows cannot rename the source while its instance lock is held.
    let result = (|| -> Result<(), String> {
        for entry in fs::read_dir(&legacy).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if ["instance.lock", "control.json", "control.json.tmp"]
                .iter()
                .any(|name| entry.file_name() == *name)
            {
                continue;
            }
            copy_profile_data(&entry.path(), &temporary.join(entry.file_name()))
                .map_err(|e| e.to_string())?;
        }
        Profile::load(&temporary, &temporary)?;
        fs::rename(&temporary, &directory).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        fs::remove_dir_all(&temporary).map_err(|e| format!("Migration failed and cleanup needs attention at {} ({e}). The original profile is unchanged.", temporary.display()))?;
    }
    result.map_err(|e| {
        format!("Profile migration failed because {e}. The original profile is unchanged.")
    })?;
    Ok(directory)
}

fn copy_profile_data(source: &Path, destination: &Path) -> std::io::Result<()> {
    let kind = fs::symlink_metadata(source)?.file_type();
    if kind.is_dir() && !kind.is_symlink() {
        fs::create_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_profile_data(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else if kind.is_file() && !kind.is_symlink() {
        fs::copy(source, destination)?;
    } else {
        return Err(std::io::Error::other(
            "Linked or special profile files require an explicit VOLTEIA_PROFILE_DIR.",
        ));
    }
    Ok(())
}

pub fn timestamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

impl Profile {
    pub fn load(dir: &Path, legacy: &Path) -> Result<Self, String> {
        let path = dir.join("profile.json");
        if !path.exists() {
            return Ok(Self {
                history: import_legacy(&legacy.join("history.json"), LIBRARY_LIMIT),
                bookmarks: import_legacy(&legacy.join("bookmarks.json"), LIBRARY_LIMIT),
                ..Self::default()
            });
        }
        let bytes = fs::read(&path).map_err(|e| format!("Cannot read profile: {e}"))?;
        if bytes.len() > MAX_PROFILE_BYTES {
            return Err("Profile exceeds 4 MB; original data was not changed.".into());
        }
        let mut profile: Self = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Cannot parse profile (original data untouched): {e}"))?;
        if profile.version != 1 {
            return Err("This profile version is not supported; data was not changed.".into());
        }
        for tab in &mut profile.tabs {
            if tab.url == "octane://newtab" {
                tab.url = HOME.into();
            }
        }
        profile.spaces.truncate(6);
        if profile.spaces.is_empty() {
            profile.spaces.push("Personal".into());
        }
        for name in &mut profile.spaces {
            *name = name.chars().take(30).collect();
        }
        profile.space = profile.space.min(profile.spaces.len() - 1);
        profile
            .tabs
            .retain(|tab| tab.url == HOME || navigation_allowed(&tab.url));
        profile.tabs.truncate(MAX_TABS);
        let mut ids = std::collections::HashSet::new();
        profile.tabs.retain(|tab| ids.insert(tab.id));
        for tab in &mut profile.tabs {
            tab.space = tab.space.min(profile.spaces.len() - 1);
            tab.title = tab.title.chars().take(160).collect();
        }
        if profile.tabs.is_empty() {
            profile.tabs = Self::default().tabs;
        }
        if !profile.tabs.iter().any(|tab| tab.id == profile.active) {
            profile.active = profile.tabs[0].id;
        }
        profile.next_id = profile
            .tabs
            .iter()
            .map(|t| t.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        profile.history.retain(|p| web_url(&p.url).is_ok());
        profile.history.truncate(LIBRARY_LIMIT);
        profile.bookmarks.retain(|p| web_url(&p.url).is_ok());
        profile.bookmarks.truncate(LIBRARY_LIMIT);
        profile.closed_tabs.retain(|tab| web_url(&tab.url).is_ok());
        profile.closed_tabs.truncate(30);
        if !crate::engine::SEARCH_ENGINES.contains(&profile.settings.search.as_str()) {
            profile.settings.search = "duckduckgo".into();
        }
        Ok(profile)
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let temporary = dir.join("profile.json.tmp");
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_PROFILE_BYTES {
            return Err("Profile exceeds 4 MB. Clear older history or bookmarks before saving; the previous profile is unchanged.".into());
        }
        let mut file = fs::File::create(&temporary).map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut file, &bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        fs::rename(&temporary, dir.join("profile.json"))
            .map_err(|e| format!("Cannot commit profile: {e}"))
    }

    pub fn visit(&mut self, url: String, title: String) {
        if web_url(&url).is_err() {
            return;
        }
        self.history.retain(|p| p.url != url);
        self.history.insert(
            0,
            Page {
                url,
                title,
                visited_at: timestamp(),
            },
        );
        self.history.truncate(LIBRARY_LIMIT);
    }

    pub fn close_tab(&mut self, id: u64) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == id) {
            let tab = self.tabs.remove(index);
            if web_url(&tab.url).is_ok() {
                self.closed_tabs.insert(0, tab);
                self.closed_tabs.truncate(30);
            }
        }
    }

    pub fn reopen_tab(&mut self) -> Result<u64, String> {
        self.reopen_tab_at(0)
    }

    pub fn reopen_tab_at(&mut self, index: usize) -> Result<u64, String> {
        if self.tabs.len() >= MAX_TABS {
            return Err("Close a tab before reopening another.".into());
        }
        let mut tab = self
            .closed_tabs
            .get(index)
            .cloned()
            .ok_or("No recently closed tab at this position.")?;
        tab.id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("Tab identifier limit reached.")?;
        tab.space = tab.space.min(self.spaces.len() - 1);
        self.closed_tabs.remove(index);
        self.active = tab.id;
        self.space = tab.space;
        self.tabs.push(tab);
        Ok(self.active)
    }
}

fn import_legacy(path: &Path, limit: usize) -> Vec<Page> {
    let Ok(bytes) = fs::read(path) else {
        return vec![];
    };
    if bytes.len() > 2 * 1024 * 1024 {
        return vec![];
    }
    let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return vec![];
    };
    if raw["version"] != 1 {
        return vec![];
    }
    serde_json::from_value::<Vec<Page>>(raw["items"].clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| web_url(&p.url).is_ok())
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configured_profile_paths_keep_legacy_support_and_new_name_precedence() {
        let legacy = directory_from_environment(|name| {
            (name == "OCTANE_PROFILE_DIR").then(|| "old-custom".into())
        })
        .unwrap();
        assert_eq!(legacy, PathBuf::from("old-custom"));
        let selected = directory_from_environment(|name| match name {
            "VOLTEIA_PROFILE_DIR" => Some("new-custom".into()),
            "OCTANE_PROFILE_DIR" => Some("old-custom".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(selected, PathBuf::from("new-custom"));
    }

    #[test]
    fn default_profile_copy_preserves_bytes_and_existing_destination() {
        let root =
            std::env::temp_dir().join(format!("volteia-migration-{}", rand::random::<u64>()));
        let legacy = root.join("OctaneBrowser");
        let mut profile = Profile::default();
        profile.tabs[0].url = "octane://newtab".into();
        profile.settings.assistant = false;
        profile.save(&legacy).unwrap();
        fs::create_dir(legacy.join("storage")).unwrap();
        fs::write(legacy.join("storage/draft"), b"unsent draft").unwrap();
        fs::write(legacy.join("control.json"), b"old-session-capability").unwrap();
        let original = fs::read(legacy.join("profile.json")).unwrap();
        let migrated = default_directory(&root).unwrap();
        assert_eq!(migrated, root.join("Volteia"));
        assert!(legacy.exists());
        assert_eq!(fs::read(migrated.join("profile.json")).unwrap(), original);
        assert_eq!(
            fs::read(migrated.join("storage/draft")).unwrap(),
            b"unsent draft"
        );
        let restored = Profile::load(&migrated, &migrated).unwrap();
        assert_eq!(fs::read(legacy.join("profile.json")).unwrap(), original);
        assert!(!migrated.join("control.json").exists());
        assert_eq!(restored.tabs[0].url, HOME);
        assert!(!restored.settings.assistant);
        fs::write(legacy.join("owner.txt"), b"keep").unwrap();
        assert_eq!(default_directory(&root).unwrap(), migrated);
        assert_eq!(fs::read(legacy.join("owner.txt")).unwrap(), b"keep");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_or_open_legacy_profile_stays_in_place() {
        let root =
            std::env::temp_dir().join(format!("volteia-migration-{}", rand::random::<u64>()));
        let legacy = root.join("OctaneBrowser");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("profile.json"), b"broken").unwrap();
        assert!(default_directory(&root).is_err());
        assert_eq!(fs::read(legacy.join("profile.json")).unwrap(), b"broken");
        assert!(!root.join("Volteia").exists());
        Profile::default().save(&legacy).unwrap();
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .open(legacy.join("instance.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        assert!(default_directory(&root).is_err());
        assert!(legacy.join("profile.json").exists());
        assert!(!root.join("Volteia").exists());
        drop(lock);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn interrupted_profile_copy_removes_partial_destination() {
        use std::os::windows::fs::OpenOptionsExt;
        let root =
            std::env::temp_dir().join(format!("volteia-migration-{}", rand::random::<u64>()));
        let legacy = root.join("OctaneBrowser");
        Profile::default().save(&legacy).unwrap();
        fs::write(legacy.join("draft"), b"unsent draft").unwrap();
        let blocked = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(legacy.join("draft"))
            .unwrap();
        assert!(default_directory(&root).is_err());
        assert!(!root.join("Volteia").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        drop(blocked);
        assert_eq!(fs::read(legacy.join("draft")).unwrap(), b"unsent draft");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn persistence_roundtrips_and_refuses_corruption() {
        let dir = std::env::temp_dir().join(format!("volteia-profile-{}", rand::random::<u64>()));
        let mut p = Profile::default();
        p.visit("https://example.org/".into(), "Example".into());
        p.settings.search = "brave".into();
        p.settings.assistant = false;
        p.save(&dir).unwrap();
        p.save(&dir).unwrap();
        let restored = Profile::load(&dir, &dir).unwrap();
        assert_eq!(restored.history.len(), 1);
        assert_eq!(restored.settings.search, "brave");
        assert!(!restored.settings.assistant);
        p.history[0].title = "x".repeat(MAX_PROFILE_BYTES);
        assert!(p.save(&dir).is_err());
        assert_eq!(
            Profile::load(&dir, &dir).unwrap().history[0].title,
            "Example"
        );
        fs::write(dir.join("profile.json"), b"broken").unwrap();
        assert!(Profile::load(&dir, &dir).is_err());
        assert_eq!(
            fs::read_to_string(dir.join("profile.json")).unwrap(),
            "broken"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn closed_tabs_recover_metadata_and_legacy_profiles_get_private_defaults() {
        let mut p = Profile::default();
        p.tabs[0].url = "https://example.org/draft".into();
        p.tabs[0].title = "Draft".into();
        p.tabs[0].pinned = true;
        p.close_tab(1);
        let id = p.reopen_tab().unwrap();
        assert_ne!(id, 1);
        assert!(p.tabs[0].pinned);
        assert_eq!(p.tabs[0].url, "https://example.org/draft");
        assert!(p.closed_tabs.is_empty());
        let legacy: Profile = serde_json::from_str(r#"{"version":1}"#).unwrap();
        assert!(
            legacy.settings.protection
                && legacy.settings.memory_saver
                && legacy.settings.block_autoplay
        );
        assert_eq!(legacy.settings.search, "duckduckgo");
    }

    #[test]
    fn selected_closed_tab_reopens_without_consuming_the_newest_entry() {
        let mut p = Profile::default();
        for id in 2..=3 {
            p.tabs.push(Tab {
                id,
                url: format!("https://example.org/{id}"),
                title: id.to_string(),
                space: 1,
                pinned: id == 2,
            });
        }
        p.next_id = 4;
        p.close_tab(2);
        p.close_tab(3);
        let restored = p.reopen_tab_at(1).unwrap();
        assert_eq!(p.tabs.last().unwrap().url, "https://example.org/2");
        assert!(p.tabs.last().unwrap().pinned);
        assert_eq!((p.active, p.space), (restored, 1));
        assert_eq!(p.closed_tabs[0].url, "https://example.org/3");
        assert!(p.reopen_tab_at(7).is_err());
        assert_eq!(p.closed_tabs.len(), 1);
    }
}
