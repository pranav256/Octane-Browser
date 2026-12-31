use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

pub const VERSION: &str = "1.77.4";
pub const READINESS_SCRIPT: &str = include_str!("../ui/protection-ready.js");
const PACKAGE: &[u8] = include_bytes!("../resources/ublock-origin-1.77.4.zip");

pub fn prepare(directory: &Path) -> Result<PathBuf, String> {
    let root = directory.join("extensions");
    let destination = root.join(format!("ublock-origin-{VERSION}"));
    if destination.join("uBlock0.chromium/manifest.json").is_file() {
        return Ok(destination.join("uBlock0.chromium"));
    }
    fs::create_dir_all(&root).map_err(|e| format!("Cannot create extension directory: {e}"))?;
    let staging = root.join(format!("install-{}", rand::random::<u64>()));
    let mut archive = zip::ZipArchive::new(Cursor::new(PACKAGE)).map_err(|e| e.to_string())?;
    archive
        .extract(&staging)
        .map_err(|e| format!("Cannot unpack bundled uBlock Origin: {e}"))?;
    let manifest = staging.join("uBlock0.chromium/manifest.json");
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if value["version"] != VERSION || value["manifest_version"] != 2 {
        return Err("Bundled uBlock Origin manifest is invalid.".into());
    }
    fs::rename(&staging, &destination)
        .map_err(|e| format!("Cannot install bundled uBlock Origin: {e}"))?;
    Ok(destination.join("uBlock0.chromium"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installs_unmodified_bundled_extension_and_reuses_it() {
        let root =
            std::env::temp_dir().join(format!("volteia-blocker-test-{}", rand::random::<u64>()));
        let path = prepare(&root).unwrap();
        let before = fs::read(path.join("manifest.json")).unwrap();
        assert_eq!(prepare(&root).unwrap(), path);
        assert_eq!(fs::read(path.join("manifest.json")).unwrap(), before);
        assert!(path.join("LICENSE.txt").is_file());
        assert!(path.join("background.html").is_file());
        fs::remove_dir_all(root).unwrap();
    }
}
