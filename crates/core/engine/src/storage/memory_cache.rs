// An in-memory ambient cache for native builds without SQLite. It follows the
// rules of the SQLite ambient cache (`offline_database::resources`), but has
// no offline regions.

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

/// Bytes counted per entry on top of its data, key and etag.
const ENTRY_OVERHEAD: u64 = 128;

/// Cache key, matching the SQLite cache: tiles by tileset and coordinates,
/// other resources by URL plus byte range.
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

/// A cached response, and when it was last used.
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

/// The entries, plus their order of use for LRU eviction.
struct Store {
    entries: HashMap<Key, Entry>,
    /// Keys by last use, oldest first.
    by_use: BTreeMap<u64, Key>,
    /// Incremented on every use, so `by_use` keys are unique.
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

    /// Evicts least recently used entries until at most `size` bytes remain.
    fn evict_to(&mut self, size: u64) {
        while self.size > size {
            let Some((_, key)) = self.by_use.pop_first() else { break };
            if let Some(entry) = self.entries.remove(&key) {
                self.size -= entry.size;
            }
        }
    }

    fn put(&mut self, key: Key, response: &Response) {
        // A 304 only refreshes the caching rules of an existing entry; it
        // never adds one.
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

/// In-memory ambient cache for native builds without SQLite.
///
/// Stores network responses up to a byte limit, counted uncompressed, and
/// evicts the least recently used entries when full. Lookups run in order on
/// a serial task group of the pool. Unlike the SQLite cache, it has no file
/// and no offline regions.
pub struct MemoryCache {
    store: Arc<Mutex<Store>>,
    answers: TaskGroup,
}

impl MemoryCache {
    /// An empty cache limited to [`DEFAULT_MAX_CACHE_SIZE`] bytes, answering
    /// lookups on `pool`.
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

    /// Sets the byte limit and evicts down to it. 0 disables the cache.
    pub fn set_maximum_ambient_cache_size(&self, size: u64) {
        let mut store = self.store.lock();
        store.maximum_size = size;
        store.evict_to(size);
    }

    /// Marks every entry stale, so it is revalidated on next use.
    pub fn invalidate_ambient_cache(&self) {
        let now = now();
        for entry in self.store.lock().entries.values_mut() {
            entry.caching.expires = Some(entry.caching.expires.map_or(now, |expires| expires.min(now)));
        }
    }

    /// Removes every entry.
    pub fn clear_ambient_cache(&self) {
        let mut store = self.store.lock();
        store.entries.clear();
        store.by_use.clear();
        store.size = 0;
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
    /// Answers with the cached response, fresh or stale; the loader decides
    /// from its caching rules. A miss answers `NotFound` with no content.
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
            // Send without holding the lock: the callback may `put` into
            // this cache.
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

    fn cache_only_request(url: &str) -> Resource {
        Resource::with_tile_data(Kind::Unknown, url, None, LoadingMethod::CACHE)
    }

    fn response_with_data(data: &str) -> Response {
        let mut response = Response::new();
        response.data = Some(Arc::new(data.as_bytes().to_vec()));
        response
    }

    fn tile_request(url: &str) -> Resource {
        let tile = TileData {
            url_template: "http://a/{z}/{x}/{y}".to_owned(),
            pixel_ratio: 1,
            x: 1,
            y: 2,
            z: 3,
            format: TileFormat::Mvt,
        };
        Resource::with_tile_data(Kind::Tile, url, Some(tile), LoadingMethod::CACHE)
    }

    fn range_request(url: &str, first: u64, last: u64) -> Resource {
        let mut resource = cache_only_request(url);
        resource.data_range = Some((first, last));
        resource
    }

    #[test]
    fn a_cached_response_comes_back_with_its_data_validators_and_caching() {
        let cache = MemoryCache::new(&pool());
        let mut response = response_with_data("tile");
        response.etag = Some("v1".to_owned());
        response.modified = Some(Timestamp::from_secs(1_000));
        response.caching = Caching { expires: Some(Timestamp::from_secs(2_000)), must_revalidate: true };

        cache.put(&cache_only_request("http://a/1"), &response);
        let cached = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(None, cached.error);
        assert_eq!(Some(b"tile".to_vec()), cached.data.as_deref().cloned());
        assert_eq!(Some("v1"), cached.etag.as_deref());
        assert_eq!(Some(Timestamp::from_secs(1_000)), cached.modified);
        assert_eq!(response.caching, cached.caching);
    }

    #[test]
    fn a_miss_answers_not_found_without_data() {
        let cache = MemoryCache::new(&pool());

        let missed = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), missed.error.as_ref().map(|error| error.reason));
        assert!(missed.no_content);
        assert!(missed.data.is_none());
    }

    #[test]
    fn a_response_without_content_is_cached_without_content() {
        let cache = MemoryCache::new(&pool());
        let mut empty = Response::new();
        empty.no_content = true;

        cache.put(&cache_only_request("http://a/empty"), &empty);
        let cached = answer(&cache, &cache_only_request("http://a/empty"));

        assert_eq!(None, cached.error);
        assert!(cached.no_content);
        assert!(cached.data.is_none());
    }

    #[test]
    fn a_volatile_resource_is_not_cached() {
        let cache = MemoryCache::new(&pool());
        let mut volatile = cache_only_request("http://a/1");
        volatile.storage_policy = StoragePolicy::Volatile;

        cache.put(&volatile, &response_with_data("tile"));
        let later = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), later.error.as_ref().map(|error| error.reason));
    }

    #[test]
    fn a_no_store_response_is_not_cached() {
        let cache = MemoryCache::new(&pool());
        let mut no_store = response_with_data("tile");
        no_store.no_store = true;

        cache.put(&cache_only_request("http://a/1"), &no_store);
        let later = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), later.error.as_ref().map(|error| error.reason));
    }

    #[test]
    fn a_tile_not_found_response_is_not_cached() {
        let cache = MemoryCache::new(&pool());
        let mut not_found = Response::new();
        not_found.tile_not_found = true;

        cache.put(&cache_only_request("http://a/1"), &not_found);
        let later = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), later.error.as_ref().map(|error| error.reason));
    }

    #[test]
    fn an_error_response_is_not_cached() {
        let cache = MemoryCache::new(&pool());
        let mut failed = response_with_data("oops");
        failed.error = Some(Box::new(ResourceError::new(Reason::Server, "500")));

        cache.put(&cache_only_request("http://a/1"), &failed);
        let later = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), later.error.as_ref().map(|error| error.reason));
    }

    #[test]
    fn a_304_refreshes_the_caching_of_a_cached_response_and_keeps_its_data() {
        let cache = MemoryCache::new(&pool());
        cache.put(&cache_only_request("http://a/1"), &response_with_data("tile"));
        let mut not_modified = Response::new();
        not_modified.not_modified = true;
        not_modified.caching.expires = Some(Timestamp::from_secs(5_000));

        cache.put(&cache_only_request("http://a/1"), &not_modified);
        let cached = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(b"tile".to_vec()), cached.data.as_deref().cloned());
        assert_eq!(Some(Timestamp::from_secs(5_000)), cached.caching.expires);
    }

    #[test]
    fn a_304_for_an_uncached_resource_adds_nothing() {
        let cache = MemoryCache::new(&pool());
        let mut not_modified = Response::new();
        not_modified.not_modified = true;

        cache.put(&cache_only_request("http://a/1"), &not_modified);
        let later = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), later.error.as_ref().map(|error| error.reason));
    }

    #[test]
    fn a_tile_is_found_by_its_coordinates_whatever_its_url() {
        let cache = MemoryCache::new(&pool());

        cache.put(&tile_request("http://a/3/1/2?token=1"), &response_with_data("tile"));
        let cached = answer(&cache, &tile_request("http://a/3/1/2?token=2"));

        assert_eq!(Some(b"tile".to_vec()), cached.data.as_deref().cloned());
    }

    #[test]
    fn each_byte_range_of_a_resource_is_cached_on_its_own() {
        let cache = MemoryCache::new(&pool());

        cache.put(&range_request("http://a/archive.pmtiles", 0, 9), &response_with_data("header"));
        let same_range = answer(&cache, &range_request("http://a/archive.pmtiles", 0, 9));
        let other_range = answer(&cache, &range_request("http://a/archive.pmtiles", 10, 19));
        let whole_file = answer(&cache, &cache_only_request("http://a/archive.pmtiles"));

        assert_eq!(Some(b"header".to_vec()), same_range.data.as_deref().cloned());
        assert_eq!(Some(Reason::NotFound), other_range.error.as_ref().map(|error| error.reason));
        assert_eq!(Some(Reason::NotFound), whole_file.error.as_ref().map(|error| error.reason));
    }

    #[test]
    fn a_full_cache_evicts_the_least_recently_used_response() {
        let cache = MemoryCache::new(&pool());
        // Room for exactly two 100-byte responses under URLs of this length.
        let one_entry = 100 + "http://a/1".len() as u64 + ENTRY_OVERHEAD;
        cache.set_maximum_ambient_cache_size(2 * one_entry);
        cache.put(&cache_only_request("http://a/1"), &response_with_data(&"x".repeat(100)));
        cache.put(&cache_only_request("http://a/2"), &response_with_data(&"x".repeat(100)));
        // Reading 1 leaves 2 as the least recently used.
        answer(&cache, &cache_only_request("http://a/1"));

        cache.put(&cache_only_request("http://a/3"), &response_with_data(&"x".repeat(100)));

        assert_eq!(None, answer(&cache, &cache_only_request("http://a/1")).error);
        assert_eq!(
            Some(Reason::NotFound),
            answer(&cache, &cache_only_request("http://a/2")).error.as_ref().map(|error| error.reason)
        );
        assert_eq!(None, answer(&cache, &cache_only_request("http://a/3")).error);
    }

    #[test]
    fn a_response_larger_than_the_cache_is_not_cached_and_evicts_nothing() {
        let cache = MemoryCache::new(&pool());
        cache.set_maximum_ambient_cache_size(1_000);
        cache.put(&cache_only_request("http://a/small"), &response_with_data("tile"));

        cache.put(&cache_only_request("http://a/big"), &response_with_data(&"x".repeat(2_000)));

        assert_eq!(
            Some(Reason::NotFound),
            answer(&cache, &cache_only_request("http://a/big")).error.as_ref().map(|error| error.reason)
        );
        assert_eq!(None, answer(&cache, &cache_only_request("http://a/small")).error);
    }

    #[test]
    fn setting_the_size_to_zero_empties_the_cache() {
        let cache = MemoryCache::new(&pool());
        cache.put(&cache_only_request("http://a/1"), &response_with_data("tile"));

        cache.set_maximum_ambient_cache_size(0);
        let later = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), later.error.as_ref().map(|error| error.reason));
    }

    #[test]
    fn nothing_is_cached_while_the_size_is_zero() {
        let cache = MemoryCache::new(&pool());
        cache.set_maximum_ambient_cache_size(0);

        cache.put(&cache_only_request("http://a/1"), &response_with_data("tile"));
        cache.set_maximum_ambient_cache_size(DEFAULT_MAX_CACHE_SIZE);
        let later = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), later.error.as_ref().map(|error| error.reason));
    }

    #[test]
    fn invalidating_makes_a_fresh_response_stale() {
        let cache = MemoryCache::new(&pool());
        let mut fresh = response_with_data("tile");
        fresh.caching.expires = Some(Timestamp::from_secs(now().secs_since_epoch() + 3600));
        cache.put(&cache_only_request("http://a/1"), &fresh);

        cache.invalidate_ambient_cache();
        let cached = answer(&cache, &cache_only_request("http://a/1"));

        assert!(cached.caching.expires.is_some_and(|expires| expires <= now()));
    }

    #[test]
    fn invalidating_makes_a_response_without_expiry_stale() {
        let cache = MemoryCache::new(&pool());
        cache.put(&cache_only_request("http://a/1"), &response_with_data("tile"));

        cache.invalidate_ambient_cache();
        let cached = answer(&cache, &cache_only_request("http://a/1"));

        assert!(cached.caching.expires.is_some_and(|expires| expires <= now()));
    }

    #[test]
    fn clearing_removes_every_response() {
        let cache = MemoryCache::new(&pool());
        cache.put(&cache_only_request("http://a/1"), &response_with_data("tile"));

        cache.clear_ambient_cache();
        let later = answer(&cache, &cache_only_request("http://a/1"));

        assert_eq!(Some(Reason::NotFound), later.error.as_ref().map(|error| error.reason));
        assert_eq!(0, cache.store.lock().size);
    }
}
