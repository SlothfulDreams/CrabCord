//! A size-bounded image cache. GPUI's default keeps every decoded image
//! (and its GPU texture) for the life of the app, which grows without limit
//! while scrolling image-heavy channels. This one evicts the least recently
//! drawn images once their decoded size passes a budget.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::Arc;

use gpui_kit::prelude::*;
use gpui_kit::*;

/// Decoded pixels kept around, in bytes.
const BUDGET: usize = 128 * 1024 * 1024;

/// Images loaded in the most recent this-many `load` calls are never
/// evicted, so nothing on screen disappears. A frame asks for each visible
/// image once, and far fewer than this are ever visible together.
const PROTECTED_LOADS: u64 = 1024;

/// Loads between eviction attempts while over budget.
const EVICT_RETRY_LOADS: u64 = 256;

struct Entry {
    item: ImageCacheItem,
    /// The `clock` value of the last `load` that asked for it.
    last_used: u64,
    /// Decoded size, once loaded.
    bytes: Option<usize>,
}

/// The app-wide cache, reachable from places that render outside the root's
/// image cache scope.
pub struct SharedImageCache(pub Entity<LruImageCache>);

impl Global for SharedImageCache {}

/// Wraps rows of a `list` or `uniform_list` in the shared cache. Those lists
/// lay their rows out after the root's cache scope has closed, so without
/// this their images would land in GPUI's never-evicted global cache.
pub fn with_image_cache(row: impl IntoElement, cx: &App) -> AnyElement {
    match cx.try_global::<SharedImageCache>() {
        Some(cache) => image_cache(cache.0.clone())
            .w_full()
            .child(row)
            .into_any_element(),
        None => row.into_any_element(),
    }
}

pub struct LruImageCache {
    entries: HashMap<u64, Entry>,
    clock: u64,
    total: usize,
    /// While over budget, when to try evicting again.
    retry_evict_at: u64,
}

impl LruImageCache {
    pub fn new(cx: &mut App) -> Entity<Self> {
        let cache = cx.new(|_| Self {
            entries: HashMap::new(),
            clock: 0,
            total: 0,
            retry_evict_at: 0,
        });
        cx.observe_release(&cache, |cache, cx| {
            for entry in std::mem::take(&mut cache.entries).into_values() {
                if let Some(Ok(image)) = entry.item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        cache
    }

    /// Drops the least recently used images until the decoded total fits.
    fn evict(&mut self, window: &mut Window, cx: &mut App) {
        if self.total <= BUDGET {
            return;
        }
        let protected_after = self.clock.saturating_sub(PROTECTED_LOADS);
        let mut candidates: Vec<(u64, u64)> = self
            .entries
            .iter()
            .filter(|(_, e)| e.bytes.is_some() && e.last_used < protected_after)
            .map(|(key, e)| (e.last_used, *key))
            .collect();
        candidates.sort_unstable();
        for (_, key) in candidates {
            if self.total <= BUDGET {
                break;
            }
            let Some(entry) = self.entries.remove(&key) else {
                continue;
            };
            self.total -= entry.bytes.unwrap_or(0);
            if let Some(Ok(image)) = entry.item.get() {
                cx.drop_image(image, Some(window));
            }
        }
    }
}

fn decoded_size(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .map(|frame| {
            let size = image.size(frame);
            size.width.0 as usize * size.height.0 as usize * 4
        })
        .sum()
}

impl ImageCache for LruImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let mut hasher = DefaultHasher::new();
        resource.hash(&mut hasher);
        let key = hasher.finish();

        self.clock += 1;
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            item: ImageCacheItem::new(resource, cx),
            last_used: 0,
            bytes: None,
        });
        entry.last_used = self.clock;
        let result = entry.item.use_image(window);
        if entry.bytes.is_none()
            && let Some(Ok(image)) = &result
        {
            let bytes = decoded_size(image);
            entry.bytes = Some(bytes);
            self.total += bytes;
            self.evict(window, cx);
        } else if self.total > BUDGET && self.clock >= self.retry_evict_at {
            // Images that were too recent to drop become eligible as others
            // are drawn; look again now and then rather than on every load.
            self.retry_evict_at = self.clock + EVICT_RETRY_LOADS;
            self.evict(window, cx);
        }
        result
    }
}
