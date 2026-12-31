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

pub fn directory() -> PathBuf {
    if let Some(path) = std::env::var_os("OCTANE_PROFILE_DIR") {
        return PathBuf::from(path);
    }
    let root = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .unwrap_or_else(|| ".".into());
    PathBuf::from(root).join("OctaneBrowser")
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
    fn persistence_roundtrips_and_refuses_corruption() {
        let dir = std::env::temp_dir().join(format!("octane-profile-{}", rand::random::<u64>()));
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
