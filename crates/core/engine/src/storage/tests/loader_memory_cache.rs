// The loader over a `MemoryCache` and a simulated network.

use std::sync::Arc;

use super::answer;
use super::network::{Network, Reply};
use crate::storage::file_source::FileSource;
use crate::storage::loader::Loader;
use crate::storage::resource::{Kind, LoadingMethod, Resource, StoragePolicy};
use crate::storage::response::Reason;
use crate::storage::{MemoryCache, OnlineFileSource};

#[test]
fn a_fresh_response_is_served_from_the_cache_without_the_network() {
    let mut network = Network::serving(|_| Reply::ok("v1").header("Cache-Control", "max-age=60"));
    let online: Arc<dyn FileSource> = Arc::<OnlineFileSource>::clone(&network.source);
    let loader =
        Loader::builder(&super::pool()).network(online).database(Arc::new(MemoryCache::new(&super::pool()))).build();
    let style = Resource::new(Kind::Style, "http://example.invalid/style.json");

    let first = network.answers(&loader, &style, 1).remove(0);
    let second = network.answers(&loader, &style, 1).remove(0);

    assert_eq!(Some(b"v1".to_vec()), first.data.as_deref().cloned());
    assert_eq!(Some(b"v1".to_vec()), second.data.as_deref().cloned());
    assert_eq!(vec!["http://example.invalid/style.json".to_owned()], network.server.requested());
}

#[test]
fn a_volatile_resource_is_fetched_from_the_network_every_time() {
    let mut network = Network::serving(|_| Reply::ok("v1").header("Cache-Control", "max-age=60"));
    let online: Arc<dyn FileSource> = Arc::<OnlineFileSource>::clone(&network.source);
    let loader =
        Loader::builder(&super::pool()).network(online).database(Arc::new(MemoryCache::new(&super::pool()))).build();
    let mut style = Resource::new(Kind::Style, "http://example.invalid/style.json");
    style.storage_policy = StoragePolicy::Volatile;

    network.answers(&loader, &style, 1);
    network.answers(&loader, &style, 1);

    assert_eq!(2, network.server.requested().len());
}

#[test]
fn a_copy_that_must_revalidate_is_sent_with_its_etag_and_kept_on_a_304() {
    let mut network = Network::serving(|resource| {
        if resource.prior_etag.as_deref() == Some("v1") {
            Reply::status(304).header("Cache-Control", "no-cache")
        } else {
            Reply::ok("v1").header("ETag", "v1").header("Cache-Control", "no-cache")
        }
    });
    let online: Arc<dyn FileSource> = Arc::<OnlineFileSource>::clone(&network.source);
    let loader =
        Loader::builder(&super::pool()).network(online).database(Arc::new(MemoryCache::new(&super::pool()))).build();
    let style = Resource::new(Kind::Style, "http://example.invalid/style.json");

    let first = network.answers(&loader, &style, 1).remove(0);
    let revalidated = network.answers(&loader, &style, 1).remove(0);

    assert_eq!(Some(b"v1".to_vec()), first.data.as_deref().cloned());
    assert_eq!(Some(b"v1".to_vec()), revalidated.data.as_deref().cloned());
    let requests = network.server.requested_resources();
    assert_eq!(2, requests.len());
    assert_eq!(None, requests[0].prior_etag);
    assert_eq!(Some("v1"), requests[1].prior_etag.as_deref());
}

#[test]
fn a_cache_only_request_fails_with_not_found_until_the_network_has_answered() {
    let mut network = Network::serving(|_| Reply::ok("v1").header("Cache-Control", "max-age=60"));
    let online: Arc<dyn FileSource> = Arc::<OnlineFileSource>::clone(&network.source);
    let loader =
        Loader::builder(&super::pool()).network(online).database(Arc::new(MemoryCache::new(&super::pool()))).build();
    let style = Resource::new(Kind::Style, "http://example.invalid/style.json");
    let cache_only =
        Resource::with_tile_data(Kind::Style, "http://example.invalid/style.json", None, LoadingMethod::CACHE);

    let before = answer(&loader, &cache_only);
    network.answers(&loader, &style, 1);
    let after = answer(&loader, &cache_only);

    assert_eq!(Some(Reason::NotFound), before.error.as_ref().map(|error| error.reason));
    assert_eq!(None, after.error);
    assert_eq!(Some(b"v1".to_vec()), after.data.as_deref().cloned());
    assert_eq!(1, network.server.requested().len());
}

#[test]
fn a_cache_of_size_zero_sends_every_request_to_the_network() {
    let mut network = Network::serving(|_| Reply::ok("v1").header("Cache-Control", "max-age=60"));
    let online: Arc<dyn FileSource> = Arc::<OnlineFileSource>::clone(&network.source);
    let cache = Arc::new(MemoryCache::new(&super::pool()));
    cache.set_maximum_ambient_cache_size(0);
    let loader = Loader::builder(&super::pool()).network(online).database(cache).build();
    let style = Resource::new(Kind::Style, "http://example.invalid/style.json");

    network.answers(&loader, &style, 1);
    network.answers(&loader, &style, 1);

    assert_eq!(2, network.server.requested().len());
}
