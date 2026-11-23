//! An on-disk cache for Discord's CDN images (avatars, emoji, attachments),
//! so restarts and revisits don't download them again, as a browser's
//! cache would.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui_kit::http_client::Url;

/// Trim the cache back to `LOW_WATER` once it grows past `HIGH_WATER`.
const HIGH_WATER: u64 = 512 * 1024 * 1024;
const LOW_WATER: u64 = 384 * 1024 * 1024;

/// Hosts whose responses never change for a given URL. Attachment URLs carry
/// a signed expiry (`ex`, `is`, `hm`) that's left out of the key, so a
/// re-signed link still hits.
const CACHED_HOSTS: [&str; 2] = ["cdn.discordapp.com", "media.discordapp.net"];
const SIGNATURE_PARAMS: [&str; 3] = ["ex", "is", "hm"];

fn directory() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("crabcord").join("media"))
}

/// The file a URL is cached in, or `None` if it shouldn't be cached.
pub fn path_for(url: &Url) -> Option<PathBuf> {
    let host = url.host_str()?;
    let cacheable = CACHED_HOSTS.contains(&host) || host.ends_with(".discordapp.net");
    if !cacheable || url.scheme() != "https" {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    host.hash(&mut hasher);
    url.path().hash(&mut hasher);
    for (key, value) in url.query_pairs() {
        if !SIGNATURE_PARAMS.contains(&key.as_ref()) {
            key.hash(&mut hasher);
            value.hash(&mut hasher);
        }
    }
    Some(directory()?.join(format!("{:016x}", hasher.finish())))
}

/// The cached body, marking it recently used.
pub fn read(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    if let Ok(file) = std::fs::File::options().write(true).open(path) {
        file.set_modified(SystemTime::now()).ok();
    }
    Some(bytes)
}

/// Stores a body, writing to a temporary file first so a crash never
/// leaves a truncated image behind.
pub fn write(path: &Path, bytes: &[u8]) {
    let Some(dir) = path.parent() else {
        return;
    };
    let temp = path.with_extension("part");
    let result = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&temp, bytes))
        .and_then(|()| std::fs::rename(&temp, path));
    if let Err(err) = result {
        tracing::debug!("could not cache {}: {err}", path.display());
    }
}

/// Deletes the least recently used files once the cache is over budget.
pub fn trim() {
    let Some(dir) = directory() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    if total <= HIGH_WATER {
        return;
    }
    files.sort_unstable();
    for (_, len, path) in files {
        if total <= LOW_WATER {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::path_for;

    fn key(url: &str) -> Option<std::ffi::OsString> {
        path_for(&url.parse().unwrap()).map(|p| p.file_name().unwrap().to_owned())
    }

    #[test]
    fn keys_ignore_attachment_signatures() {
        let a = key("https://cdn.discordapp.com/attachments/1/2/a.png?ex=1&is=2&hm=3&width=40");
        let b = key("https://cdn.discordapp.com/attachments/1/2/a.png?ex=9&is=8&hm=7&width=40");
        assert!(a.is_some());
        assert_eq!(a, b);
        assert_ne!(
            a,
            key("https://cdn.discordapp.com/attachments/1/2/a.png?width=80")
        );
    }

    #[test]
    fn only_caches_discord_media() {
        assert!(key("https://example.com/a.png").is_none());
        assert!(key("https://images-ext-1.discordapp.net/external/x").is_some());
    }
}
