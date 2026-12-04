// The ambient cache of a native build without SQLite: the copies the network
// answers, in memory, under the same rules as the cache database's ambient
// cache (`offline_database::resources`), without its offline regions.

use std::collections::BTreeMap;
use std::sync::Arc;

use mln_style::hash::HashMap;
use parking_lot::Mutex;

use crate::exec::pool::{Pool, TaskGroup};
use crate::storage::chrono::{Timestamp, now};
use crate::storage::constants::{ASSET_PROTOCOL, DEFAULT_MAX_CACHE_SIZE, FILE_PROTOCOL};
use crate::storage::file_source::{Cache, FileSource};
use crate::storage::request::Responder;
use crate::storage::resource::{Kind, LoadingMethod, Resource, StoragePolicy};
use crate::storage::response::{Caching, Data, Reason, ResourceError, Response};

/// The bytes a copy costs beyond its data and key: its caching rules,
/// validators and bookkeeping.
const ENTRY_OVERHEAD: u64 = 128;

/// Where a copy is kept: a tile by its tileset and coordinates, another
/// resource by its URL and the byte range it asks for, as the cache database
/// keys them.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Tile { url_template: String, pixel_ratio: u8, x: i32, y: i32, z: i8 },
    Resource(String),
}

impl Key {
    fn of(resource: &Resource) -> Self {
        match resource.tile_data.as_ref().filter(|_| resource.kind == Kind::Tile) {
            Some(tile) => Key::Tile {
                url_template: tile.url_template.clone(),
                pixel_ratio: tile.pixel_ratio,
                x: tile.x,
                y: tile.y,
                z: tile.z,
            },
            None => Key::Resource(match resource.data_range {
                None => resource.url.clone(),
                Some((first, last)) => {
                    let sep = if resource.url.contains('?') { '&' } else { '?' };
                    format!("{}{sep}_mlnRange={first}-{last}", resource.url)
                }
            }),
        }
    }

    fn size(&self) -> u64 {
        match self {
            Key::Tile { url_template, .. } => url_template.len() as u64,
            Key::Resource(url) => url.len() as u64,
        }
    }
}

/// A stored copy: what a response to its resource said, and when it was
/// last used.
struct Entry {
    data: Option<Data>,
    no_content: bool,
    etag: Option<String>,
    modified: Option<Timestamp>,
    caching: Caching,
    size: u64,
    used: u64,
}

impl Entry {
    fn response(&self) -> Response {
        let mut response = Response::new();
        response.data.clone_from(&self.data);
        response.no_content = self.no_content;
        response.etag.clone_from(&self.etag);
        response.modified = self.modified;
        response.caching = self.caching;
        response
    }
}

/// The copies, and their order of use for eviction.
struct Store {
    entries: HashMap<Key, Entry>,
    /// The keys by when they were last used, least recently first.
    by_use: BTreeMap<u64, Key>,
    /// Counts uses, so each has its own place in `by_use`.
    clock: u64,
    size: u64,
    maximum_size: u64,
}

impl Store {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn get(&mut self, key: &Key) -> Option<Response> {
        let used = self.tick();
        let entry = self.entries.get_mut(key)?;
        self.by_use.remove(&entry.used);
        entry.used = used;
        self.by_use.insert(used, key.clone());
        Some(entry.response())
    }

    fn remove(&mut self, key: &Key) {
        if let Some(entry) = self.entries.remove(key) {
            self.by_use.remove(&entry.used);
            self.size -= entry.size;
        }
    }

    /// Evicts the least recently used copies until the store holds at most
    /// `size` bytes.
    fn evict_to(&mut self, size: u64) {
        while self.size > size {
            let Some((_, key)) = self.by_use.pop_first() else { break };
            if let Some(entry) = self.entries.remove(&key) {
                self.size -= entry.size;
            }
        }
    }

    fn put(&mut self, key: Key, response: &Response) {
        // A copy the cache has, as for a 304, only renews its caching rules,
        // and never adds one.
        if response.not_modified || response.prior {
            let used = self.tick();
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.caching = response.caching;
                self.by_use.remove(&entry.used);
                entry.used = used;
                self.by_use.insert(used, key);
            }
            return;
        }
        let data = if response.no_content { None } else { response.data.clone() };
        let size = data.as_ref().map_or(0, |data| data.len() as u64)
            + key.size()
            + response.etag.as_ref().map_or(0, |etag| etag.len() as u64)
            + ENTRY_OVERHEAD;
        self.remove(&key);
        if size > self.maximum_size {
            return;
        }
        self.evict_to(self.maximum_size - size);
        let used = self.tick();
        self.by_use.insert(used, key.clone());
        self.size += size;
        let entry = Entry {
            data,
            no_content: response.no_content,
            etag: response.etag.clone(),
            modified: response.modified,
            caching: response.caching,
            size,
            used,
        };
        self.entries.insert(key, entry);
    }
}

/// The ambient cache in memory, for a native build without SQLite: it keeps
/// what the network answers, up to a size in bytes of the data it holds,
/// uncompressed, and evicts the least recently used copies to make room. It
/// answers requests in order on a pool, as the cache database does on its
/// thread. Unlike the database, it has no file and no offline regions.
pub struct MemoryCache {
    store: Arc<Mutex<Store>>,
    answers: TaskGroup,
}

impl MemoryCache {
    /// An empty cache of up to [`DEFAULT_MAX_CACHE_SIZE`] bytes, which
    /// answers requests on `pool`.
    #[must_use]
    pub fn new(pool: &Pool) -> Self {
        let store = Store {
            entries: HashMap::default(),
            by_use: BTreeMap::new(),
            clock: 0,
            size: 0,
            maximum_size: DEFAULT_MAX_CACHE_SIZE,
        };
        MemoryCache { store: Arc::new(Mutex::new(store)), answers: TaskGroup::serial(pool) }
    }

    /// Limits the cache to `size` bytes, evicting copies to fit; 0 disables
    /// it.
    pub fn set_maximum_ambient_cache_size(&self, size: u64) {
        let mut store = self.store.lock();
        store.maximum_size = size;
        store.evict_to(size);
    }

    /// Makes the copies stale, so maps revalidate them when they next use
    /// them.
    pub fn invalidate_ambient_cache(&self) {
        let now = now();
        for entry in self.store.lock().entries.values_mut() {
            entry.caching.expires = Some(entry.caching.expires.map_or(now, |expires| expires.min(now)));
        }
    }

    /// Erases the copies.
    pub fn clear_ambient_cache(&self) {
        let mut store = self.store.lock();
        store.entries.clear();
        store.by_use.clear();
        store.size = 0;
    }

    /// Returns once the requests sent before have been answered.
    #[cfg(test)]
    pub(crate) fn wait(&self) {
        self.answers.wait();
    }
}

impl Cache for MemoryCache {
    fn put(&self, resource: &Resource, response: &Response) {
        if resource.storage_policy == StoragePolicy::Volatile
            || response.error.is_some()
            || response.no_store
            || response.tile_not_found
        {
            return;
        }
        let mut store = self.store.lock();
        if store.maximum_size != 0 {
            store.put(Key::of(resource), response);
        }
    }
}

impl FileSource for MemoryCache {
    /// Answers with the stored copy, whatever its freshness: its caching
    /// rules say how it may be used. Without one, the answer has no content
    /// and a `NotFound` error.
    fn load(&self, resource: &Resource, responder: Responder) {
        let (store, resource) = (Arc::clone(&self.store), resource.clone());
        self.answers.spawn(move || {
            if responder.is_cancelled() {
                return;
            }
            let copy = if resource.storage_policy == StoragePolicy::Volatile {
                None
            } else {
                let mut store = store.lock();
                if store.maximum_size == 0 { None } else { store.get(&Key::of(&resource)) }
            };
            // Sent without the store's lock, as the requester may store the
            // network's answer from its callback.
            responder.send(copy.unwrap_or_else(|| {
                let mut response = Response::new();
                response.no_content = true;
                response.error = Some(Box::new(ResourceError::new(Reason::NotFound, "Not found in the ambient cache")));
                response
            }));
        });
    }

    fn can_request(&self, resource: &Resource) -> bool {
        resource.has_loading_method(LoadingMethod::CACHE)
            && !resource.url.starts_with(ASSET_PROTOCOL)
            && !resource.url.starts_with(FILE_PROTOCOL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::resource::{TileData, TileFormat};
    use crate::storage::tests::{answer, pool};

    fn resource(url: &str) -> Resource {
        Resource::with_tile_data(Kind::Unknown, url, None, LoadingMethod::CACHE)
    }

    fn ok(data: &str) -> Response {
        let mut response = Response::new();
        response.data = Some(Arc::new(data.as_bytes().to_vec()));
        response
    }

    /// The stored copy's data, or `None` without one.
    fn stored(cache: &MemoryCache, resource: &Resource) -> Option<String> {
        let response = answer(cache, resource);
        response
            .error
            .is_none()
            .then(|| String::from_utf8(response.data.as_deref().cloned().unwrap_or_default()).unwrap())
    }

    #[test]
    fn a_stored_copy_answers_with_its_validators_and_caching() {
        let cache = MemoryCache::new(&pool());
        let mut response = ok("tile");
        response.etag = Some("v1".to_owned());
        response.modified = Some(Timestamp::from_secs(1_000));
        response.caching = Caching { expires: Some(Timestamp::from_secs(2_000)), must_revalidate: true };
        cache.put(&resource("http://a/1"), &response);

        let copy = answer(&cache, &resource("http://a/1"));
        assert_eq!(Some(b"tile".to_vec()), copy.data.as_deref().cloned());
        assert_eq!((Some("v1"), Some(Timestamp::from_secs(1_000))), (copy.etag.as_deref(), copy.modified));
        assert_eq!(response.caching, copy.caching);
        assert_eq!(None, stored(&cache, &resource("http://a/2")));
    }

    #[test]
    fn a_copy_without_content_reads_back_without_content() {
        let cache = MemoryCache::new(&pool());
        let mut response = Response::new();
        response.no_content = true;
        cache.put(&resource("http://a/empty"), &response);
        let copy = answer(&cache, &resource("http://a/empty"));
        assert!(copy.error.is_none() && copy.no_content && copy.data.is_none());
    }

    #[test]
    fn what_must_not_be_kept_is_not_stored() {
        let cache = MemoryCache::new(&pool());
        let mut volatile = resource("http://a/volatile");
        volatile.storage_policy = StoragePolicy::Volatile;
        cache.put(&volatile, &ok("x"));
        let mut no_store = ok("x");
        no_store.no_store = true;
        cache.put(&resource("http://a/no-store"), &no_store);
        let mut not_found = ok("");
        not_found.tile_not_found = true;
        cache.put(&resource("http://a/not-found"), &not_found);
        let mut error = ok("x");
        error.error = Some(Box::new(ResourceError::new(Reason::Server, "500")));
        cache.put(&resource("http://a/error"), &error);

        let mut permanent = volatile;
        permanent.storage_policy = StoragePolicy::Permanent;
        for resource in
            [permanent, resource("http://a/no-store"), resource("http://a/not-found"), resource("http://a/error")]
        {
            assert_eq!(None, stored(&cache, &resource), "{}", resource.url);
        }
    }

    /// A 304, or the copy that one delivered, renews the stored copy's
    /// caching rules, and adds no copy of its own.
    #[test]
    fn a_revalidation_renews_only_a_copy_the_cache_has() {
        let cache = MemoryCache::new(&pool());
        cache.put(&resource("http://a/1"), &ok("tile"));
        let mut not_modified = Response::new();
        not_modified.not_modified = true;
        not_modified.caching.expires = Some(Timestamp::from_secs(5_000));
        cache.put(&resource("http://a/1"), &not_modified);
        cache.put(&resource("http://a/2"), &not_modified);

        let copy = answer(&cache, &resource("http://a/1"));
        assert_eq!(
            (Some(b"tile".to_vec()), Some(Timestamp::from_secs(5_000))),
            (copy.data.as_deref().cloned(), copy.caching.expires)
        );
        assert_eq!(None, stored(&cache, &resource("http://a/2")));
    }

    /// A tile is kept by its tileset and coordinates, whatever its URL, and
    /// a byte range of a resource apart from the others.
    #[test]
    fn tiles_and_ranges_are_kept_as_the_database_keeps_them() {
        let cache = MemoryCache::new(&pool());
        let tile = |url: &str| {
            let data = TileData {
                url_template: "http://a/{z}/{x}/{y}".to_owned(),
                pixel_ratio: 1,
                x: 1,
                y: 2,
                z: 3,
                format: TileFormat::Mvt,
            };
            Resource::with_tile_data(Kind::Tile, url, Some(data), LoadingMethod::CACHE)
        };
        cache.put(&tile("http://a/3/1/2?token=1"), &ok("tile"));
        assert_eq!(Some("tile".to_owned()), stored(&cache, &tile("http://a/3/1/2?token=2")));

        let range = |first, last| {
            let mut resource = resource("http://a/archive.pmtiles");
            resource.data_range = Some((first, last));
            resource
        };
        cache.put(&range(0, 9), &ok("header"));
        assert_eq!(Some("header".to_owned()), stored(&cache, &range(0, 9)));
        assert_eq!(None, stored(&cache, &range(10, 19)));
        assert_eq!(None, stored(&cache, &resource("http://a/archive.pmtiles")));
    }

    #[test]
    fn the_least_recently_used_copies_make_room() {
        let cache = MemoryCache::new(&pool());
        let size = |url: &str| 100 + url.len() as u64 + ENTRY_OVERHEAD;
        cache.set_maximum_ambient_cache_size(2 * size("http://a/1"));
        let hundred = "x".repeat(100);
        cache.put(&resource("http://a/1"), &ok(&hundred));
        cache.put(&resource("http://a/2"), &ok(&hundred));
        // A read makes 1 the more recently used.
        assert!(stored(&cache, &resource("http://a/1")).is_some());
        cache.put(&resource("http://a/3"), &ok(&hundred));

        assert!(stored(&cache, &resource("http://a/1")).is_some());
        assert_eq!(None, stored(&cache, &resource("http://a/2")));
        assert!(stored(&cache, &resource("http://a/3")).is_some());

        // A copy bigger than the whole cache isn't kept, and evicts nothing.
        cache.put(&resource("http://a/big"), &ok(&"x".repeat(1000)));
        assert_eq!(None, stored(&cache, &resource("http://a/big")));
        assert!(stored(&cache, &resource("http://a/3")).is_some());
    }

    #[test]
    fn a_size_of_zero_disables_the_cache_and_a_smaller_size_evicts() {
        let cache = MemoryCache::new(&pool());
        cache.put(&resource("http://a/1"), &ok("tile"));
        cache.set_maximum_ambient_cache_size(0);
        assert_eq!(None, stored(&cache, &resource("http://a/1")));
        cache.put(&resource("http://a/1"), &ok("tile"));
        cache.set_maximum_ambient_cache_size(DEFAULT_MAX_CACHE_SIZE);
        assert_eq!(None, stored(&cache, &resource("http://a/1")));
    }

    #[test]
    fn invalidating_makes_the_copies_stale_and_clearing_erases_them() {
        let cache = MemoryCache::new(&pool());
        let mut fresh = ok("tile");
        fresh.caching.expires = Some(Timestamp::from_secs(now().secs_since_epoch() + 3600));
        cache.put(&resource("http://a/fresh"), &fresh);
        cache.put(&resource("http://a/forever"), &ok("tile"));
        cache.invalidate_ambient_cache();
        for url in ["http://a/fresh", "http://a/forever"] {
            let copy = answer(&cache, &resource(url));
            assert!(copy.caching.expires.is_some_and(|expires| expires <= now()), "{url}");
        }

        cache.clear_ambient_cache();
        assert_eq!(None, stored(&cache, &resource("http://a/fresh")));
        assert_eq!(0, cache.store.lock().size);
    }
}
