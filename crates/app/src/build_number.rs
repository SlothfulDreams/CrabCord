//! The Discord web app build number from the last launch, so a saved
//! account can connect without waiting for the page that carries it.

use std::path::PathBuf;

fn path() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("crabcord").join("build-number"))
}

pub fn load() -> Option<u32> {
    std::fs::read_to_string(path()?).ok()?.trim().parse().ok()
}

pub fn save(build: u32) {
    let Some(path) = path() else { return };
    let Some(dir) = path.parent() else { return };
    let saved =
        std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&path, build.to_string()));
    if let Err(err) = saved {
        tracing::warn!("could not save the build number: {err}");
    }
}
