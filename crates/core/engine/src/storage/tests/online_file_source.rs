// The tests run the online file source over the simulated network
// (`super::network`): its server answers on the test's thread, and its
// clock moves only when a test moves it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use super::network::{Answers, Network, Reply};
use crate::storage::chrono::{Timestamp, now, rfc1123};
use crate::storage::file_source::FileSource;
use crate::storage::http_header_transform::HttpHeaderTransform;
use crate::storage::network_status::Status;
use crate::storage::request::Request;
use crate::storage::resource::{Kind, Priority, Resource};
use crate::storage::resource_transform::FinishedCallback;
use crate::storage::response::{Reason, ResourceError, Response};

/// The URL of `path` on the simulated server.
fn url(path: &str) -> String {
    format!("http://example.invalid{path}")
}

fn resource(path: &str) -> Resource {
    Resource::new(Kind::Unknown, url(path))
}

fn data(res: &Response) -> &[u8] {
    res.data.as_deref().map(Vec::as_slice).expect("data")
}

/// A server that answers every transfer with "Hello World!" and no
/// headers.
fn hello() -> Network {
    Network::serving(|_| Reply::ok("Hello World!"))
}

/// A server whose first answer is a 500, and every later one "Hello
/// World!".
fn temporary_error() -> Network {
    let answered = AtomicU32::new(0);
    Network::serving(move |_| {
        if answered.fetch_add(1, Ordering::SeqCst) == 0 { Reply::status(500) } else { Reply::ok("Hello World!") }
    })
}

/// Checks a response that came without caching headers: stale at once.
fn assert_uncached(res: &Response) {
    assert!(res.caching.expires.is_some_and(|expires| expires <= now()));
    assert!(!res.caching.must_revalidate);
    assert!(res.modified.is_none());
    assert!(res.etag.is_none());
}

/// Checks an error response, which has no data and no caching rules.
fn assert_error(res: &Response, reason: Reason) {
    assert_eq!(reason, res.error.as_ref().expect("error").reason);
    assert!(res.data.is_none());
    assert!(res.caching.expires.is_none());
    assert!(!res.caching.must_revalidate);
    assert!(res.modified.is_none());
    assert!(res.etag.is_none());
}

/// Answers the held transfers one at a time, the next once the source has
/// run with the last one's answer, until none is left.
fn answer_in_turn(network: &mut Network) {
    network.run();
    loop {
        let held = network.server.held();
        if held.is_empty() {
            return;
        }
        for transfer in held {
            transfer.respond(200, Vec::new(), b"Response".to_vec());
        }
        network.run();
    }
}

#[test]
fn a_request_dropped_before_it_starts_makes_no_transfer() {
    let mut network = hello();
    let (request, answers) = network.request(&resource("/test"));
    drop(request);
    network.run();
    assert_eq!(Vec::<String>::new(), network.server.requested());
    assert!(answers.lock().is_empty());

    // Nor does one dropped before the source took it.
    let (request, responder) = Request::new(|_| panic!("Callback should not be called"));
    drop(request);
    network.source.load(&resource("/test"), responder);
    network.run();
    assert_eq!(Vec::<String>::new(), network.server.requested());
}

#[test]
fn a_dropped_request_leaves_another_for_the_same_url_answered() {
    let mut network = hello();
    let (cancelled, not_answered) = network.request(&resource("/test"));
    let (_request, answers) = network.request(&resource("/test"));
    drop(cancelled);
    network.run();

    assert!(not_answered.lock().is_empty());
    let answers = answers.lock();
    assert_eq!(1, answers.len());
    assert_eq!(None, answers[0].error);
    assert_eq!(b"Hello World!", data(&answers[0]));
    assert_uncached(&answers[0]);
}

#[test]
fn temporary_error_is_retried_after_a_second() {
    let mut network = temporary_error();
    let (_request, answers) = network.request(&resource("/temporary-error"));
    network.run();
    {
        let answers = answers.lock();
        assert_eq!(1, answers.len());
        assert_error(&answers[0], Reason::Server);
        assert_eq!("HTTP status code 500", answers[0].error.as_ref().unwrap().message);
    }

    network.advance(Duration::from_millis(999));
    assert_eq!(1, network.server.requested().len(), "no retry before a second");
    network.advance(Duration::from_millis(1));
    let answers = answers.lock();
    assert_eq!(2, answers.len());
    assert_eq!(None, answers[1].error);
    assert_eq!(b"Hello World!", data(&answers[1]));
    assert_uncached(&answers[1]);
}

#[test]
fn a_connection_error_is_retried_with_a_doubling_backoff() {
    let mut network = Network::serving(|_| Reply::Refused);
    let (_request, answers) = network.request(&resource("/"));
    network.run();
    assert_eq!(1, answers.lock().len());

    // The backoff doubles: a second, then two.
    for backoff in [1000, 2000] {
        let answered = answers.lock().len();
        network.advance(Duration::from_millis(backoff - 1));
        assert_eq!(answered, answers.lock().len(), "no retry before {backoff} ms");
        network.advance(Duration::from_millis(1));
        assert_eq!(answered + 1, answers.lock().len(), "a retry after {backoff} ms");
    }
    for answer in answers.lock().iter() {
        assert_error(answer, Reason::Connection);
    }
}

/// A response revalidates when it expires, each time. Its lifetime is a
/// minute, which the source counts in whole seconds: 59 or 60.
#[test]
fn a_response_is_revalidated_each_time_it_expires() {
    let mut network = Network::serving(|_| Reply::ok("Hello World!").header("Cache-Control", "max-age=60"));
    let (_request, answers) = network.request(&resource("/test"));
    network.run();
    for answered in 1..4 {
        network.advance(Duration::from_secs(58));
        assert_eq!(answered, answers.lock().len(), "no revalidation before the response expires");
        network.advance(Duration::from_secs(2));
        assert_eq!(answered + 1, answers.lock().len(), "a revalidation once it expires");
    }
    for res in answers.lock().iter() {
        assert_eq!(None, res.error);
        assert_eq!(b"Hello World!", data(res));
        assert!(res.caching.expires.is_some());
        assert!(!res.caching.must_revalidate);
        assert!(res.modified.is_none());
        assert!(res.etag.is_none());
    }
}

/// A response that is fresh isn't asked for again while it is, whatever the
/// order of its caching headers: here tile.openstreetmap.org's, whose
/// `Expires`, after `max-age`, is in the past.
#[test]
fn a_fresh_response_is_not_requested_again() {
    let mut network = Network::serving(|_| {
        Reply::ok("tile")
            .header("ETag", "\"a\"")
            .header("Cache-Control", "max-age=88823, stale-while-revalidate=604800, stale-if-error=604800")
            .header("Expires", "Wed, 18 Nov 2026 02:37:39 GMT")
            .header("Age", "67981")
    });
    let (_request, answers) = network.request(&resource("/0/0/0.png"));
    network.run();
    // Less than the 88823 - 67981 seconds it stays fresh.
    network.advance(Duration::from_secs(3600));

    let answers = answers.lock();
    assert_eq!(1, answers.len());
    assert_eq!(None, answers[0].error);
    assert!(answers[0].caching.expires.is_some_and(|expires| expires > now()), "fresh");
    assert_eq!(1, network.server.requested().len());
}

/// A 404 isn't requested again, even with caching headers.
#[test]
fn a_not_found_is_not_requested_again() {
    for reply in [|| Reply::status(404), || Reply::status(404).header("Cache-Control", "max-age=30")] {
        let mut network = Network::serving(move |_| reply());
        let (_request, answers) = network.request(&resource("/style.json"));
        network.run();
        network.advance(Duration::from_secs(3600));

        let answers = answers.lock();
        assert_eq!(1, answers.len());
        assert_error(&answers[0], Reason::NotFound);
        assert_eq!(1, network.server.requested().len());
    }
}

/// A response that came expired has no freshness lifetime to revalidate it
/// at: the source doesn't ask for it again until it is requested anew.
#[test]
fn an_expired_response_is_not_requested_again() {
    let mut network =
        Network::serving(|_| Reply::ok("Hello World!").header("Expires", rfc1123(Timestamp::from_secs(10000))));
    let (_request, answers) = network.request(&resource("/test"));
    network.run();
    network.advance(Duration::from_secs(3600));

    let answers = answers.lock();
    assert_eq!(1, answers.len());
    assert_eq!(None, answers[0].error);
    assert!(now() >= answers[0].caching.expires.expect("expires"));
    assert!(!answers[0].caching.must_revalidate);
    assert_eq!(1, network.server.requested().len());
}

/// The freshness lifetime counts from the server's `Date`, whatever its
/// clock says.
#[test]
fn the_freshness_lifetime_counts_from_the_servers_date() {
    let mut network = Network::serving(|_| {
        Reply::ok("Response")
            .header("Date", "Fri, 01 Jan 2010 10:00:00 GMT")
            .header("Expires", "Fri, 01 Jan 2010 10:01:00 GMT")
    });
    let (_request, answers) = network.request(&resource("/clockskew"));
    network.run();

    let answers = answers.lock();
    assert_eq!(None, answers[0].error);
    let lifetime = answers[0].caching.expires.expect("expires").secs_since_epoch() - now().secs_since_epoch();
    assert!((58..=60).contains(&lifetime), "a minute's lifetime, not {lifetime}s");
}

#[test]
fn a_copy_that_expires_later_is_not_requested_before() {
    let mut network = hello();
    let far_ahead = Timestamp::from_secs(now().secs_since_epoch() + 100_000);

    // A copy that expires far ahead isn't requested before it does.
    let mut fresh = resource("/test");
    fresh.prior_caching.expires = Some(far_ahead);
    let (_first, first) = network.request(&fresh);
    // Without an expiry, at once.
    let (_second, second) = network.request(&resource("/test"));
    let (_third, third) = network.request(&fresh);
    network.run();
    network.advance(Duration::from_secs(3600));

    assert_eq!(1, second.lock().len());
    assert!(first.lock().is_empty());
    assert!(third.lock().is_empty());
    assert_eq!(1, network.server.requested().len());
}

#[test]
fn an_update_waits_for_the_minimum_update_interval() {
    let mut network = hello();
    let mut resource = resource("/test");
    resource.prior_caching.expires = Some(now());
    resource.minimum_update_interval = Duration::from_secs(1);

    let (_request, answers) = network.request(&resource);
    network.run();
    network.advance(Duration::from_millis(999));
    assert!(answers.lock().is_empty(), "no request before the minimum update interval");
    network.advance(Duration::from_millis(1));
    assert_eq!(1, answers.lock().len());
}

/// The network becoming reachable retries the requests that wait, and
/// leaves alone the one whose retry is in flight.
#[test]
fn reachability_does_not_restart_a_request_in_flight() {
    let refused = AtomicBool::new(false);
    let mut network =
        Network::serving(move |_| if refused.swap(true, Ordering::SeqCst) { Reply::Hold } else { Reply::Refused });
    let (_request, answers) = network.request(&resource("/delayed"));
    network.run();
    network.advance(Duration::from_secs(1));
    assert_eq!(2, network.server.requested().len(), "the retry is in flight");
    network.status.reachable();
    network.run();
    assert_eq!(Vec::<String>::new(), network.server.requested(), "no second transfer");

    for transfer in network.server.held() {
        transfer.respond(200, Vec::new(), b"Response".to_vec());
    }
    network.run();
    let answers = answers.lock();
    assert_eq!(2, answers.len());
    assert_eq!(None, answers[1].error);
    assert_eq!(b"Response", data(&answers[1]));
    assert_uncached(&answers[1]);
    assert_eq!(Vec::<String>::new(), network.server.requested());
}

/// The network becoming reachable ends the backoff of a request that failed
/// to connect: it retries at once.
#[test]
fn reachability_ends_a_backoff_at_once() {
    let mut network = Network::serving(|_| Reply::Refused);
    let (_request, answers) = network.request(&resource("/test"));
    network.run();
    assert_eq!(1, answers.lock().len());

    // The clock stays where it is, a second before the backoff ends.
    network.status.reachable();
    network.run();
    let answers = answers.lock();
    assert_eq!(2, answers.len());
    for answer in answers.iter() {
        assert_error(answer, Reason::Connection);
    }
}

#[test]
fn offline_a_request_fails_at_once_and_loads_once_back_online() {
    let mut network = hello();
    assert_eq!(network.status.get(), Status::Online, "Default status should be Online");
    network.status.set(Status::Offline);

    // Offline, the request fails at once, without a transfer, then loads
    // once back online.
    let (_request, answers) = network.request(&resource("/test"));
    network.run();
    assert_eq!(1, answers.lock().len());
    assert_eq!(Reason::Connection, answers.lock()[0].error.as_ref().expect("an error").reason);
    assert_eq!(Vec::<String>::new(), network.server.requested());

    network.status.set(Status::Online);
    network.run();
    let answers = answers.lock();
    assert_eq!(2, answers.len());
    assert_eq!(None, answers[1].error);
    assert!(answers[1].data.is_some());
}

/// A 429 reports when to retry, from `Retry-After` or `x-rate-limit-reset`,
/// if it says, and no time if it doesn't.
#[test]
fn a_rate_limit_reports_when_to_retry() {
    type Case = (&'static str, fn() -> Reply, bool);
    let cases: [Case; 3] = [
        ("Retry-After", || Reply::status(429).header("Retry-After", "1"), true),
        (
            "x-rate-limit-reset",
            || Reply::status(429).header("x-rate-limit-reset", (now().secs_since_epoch() + 1).to_string()),
            true,
        ),
        ("no header", || Reply::status(429), false),
    ];
    for (case, reply, retry_after) in cases {
        let mut network = Network::serving(move |_| reply());
        // The reset time has whole seconds, so it can pass before the
        // response arrives; it's only certain to be after the request.
        let requested_at = now();
        let (_request, answers) = network.request(&resource("/rate-limit"));
        network.run();

        let answers = answers.lock();
        let error = answers[0].error.as_ref().expect("error");
        assert_eq!(Reason::RateLimit, error.reason, "{case}");
        match error.retry_after {
            Some(at) => assert!(retry_after && requested_at < at, "{case}"),
            None => assert!(!retry_after, "{case}"),
        }
    }
}

/// Waiting requests start by priority, then by their resources' order as it
/// is when a connection frees up, which the requester may have changed since
/// it made the request, and one cancelled meanwhile doesn't start.
#[test]
fn waiting_requests_start_by_priority_then_order() {
    let mut network = Network::holding();
    network.source.set_maximum_concurrent_requests(1);
    let resources: Vec<Resource> = (0..6)
        .map(|order| {
            let mut resource = resource(&format!("/load/{order}"));
            resource.order.set(order);
            if order == 5 {
                resource.set_priority(Priority::Low);
                resource.order.set(0);
            }
            resource
        })
        .collect();
    let mut requests: Vec<Option<Request>> =
        resources.iter().map(|resource| Some(network.request(resource).0)).collect();
    // The first request starts; the others wait for it.
    network.run();

    resources[4].order.set(1);
    resources[1].order.set(5);
    requests[2] = None;
    answer_in_turn(&mut network);
    let expected: Vec<String> = [0, 4, 3, 1, 5].iter().map(|n| url(&format!("/load/{n}"))).collect();
    assert_eq!(expected, network.server.requested());
}

/// The requests share one transfer, and each takes the answer.
#[test]
fn requests_for_one_url_share_a_transfer() {
    let mut network = Network::serving(|_| Reply::ok("Request"));
    let requests: Vec<(Request, Answers)> = (0..100).map(|_| network.request(&resource("/load"))).collect();
    network.run();
    assert!(requests.iter().all(|(_, answers)| answers.lock().len() == 1));
    assert_eq!(1, network.server.requested().len());
}

#[test]
fn a_failed_resource_transform_fails_the_request() {
    let mut network = hello();
    network.source.set_resource_transform(Some(Arc::new(|_kind: Kind, _url: &str, finished: FinishedCallback| {
        finished(Err(ResourceError::new(Reason::Other, "No credential")));
    })));

    let (_request, answers) = network.request(&resource("/test"));
    network.run();
    let answers = answers.lock();
    let error = answers[0].error.as_ref().expect("error");
    assert_eq!(Reason::Other, error.reason);
    assert_eq!("No credential", error.message);
    assert!(answers[0].data.is_none());
    assert_eq!(Vec::<String>::new(), network.server.requested());
}

/// A retry of a request that the resource transform failed asks the
/// transform again instead of loading the original URL.
#[test]
fn a_retry_asks_a_failed_resource_transform_again() {
    let mut network = hello();
    let transforms = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&transforms);
    network.source.set_resource_transform(Some(Arc::new(
        move |_kind: Kind, original: &str, finished: FinishedCallback| {
            assert_eq!(url("/delayed"), original);
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                finished(Err(ResourceError::new(Reason::Connection, "Offline")));
            } else {
                finished(Ok(url("/test")));
            }
        },
    )));

    let (_request, answers) = network.request(&resource("/delayed"));
    network.run();
    {
        let answers = answers.lock();
        let error = answers[0].error.as_ref().expect("error");
        assert_eq!(Reason::Connection, error.reason);
        assert_eq!("Offline", error.message);
    }
    // Retries now instead of after the backoff.
    network.status.reachable();
    network.run();
    let answers = answers.lock();
    assert_eq!(2, answers.len());
    assert_eq!(None, answers[1].error);
    assert_eq!(b"Hello World!", data(&answers[1]));
    assert_eq!(2, transforms.load(Ordering::SeqCst));
    assert_eq!(vec![url("/test")], network.server.requested());
}

/// The header transform sees the URL that the resource transform wrote, and
/// runs again for a retry.
#[test]
fn a_header_transform_runs_for_every_attempt() {
    let mut network = temporary_error();
    let target = url("/temporary-error");
    let rewritten = target.clone();
    network.source.set_resource_transform(Some(Arc::new(
        move |_kind: Kind, _url: &str, finished: FinishedCallback| {
            finished(Ok(rewritten.clone()));
        },
    )));
    let urls = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&urls);
    network.source.set_http_header_transform(HttpHeaderTransform::new(Some(Arc::new(move |kind: Kind, url: &str| {
        seen.lock().push((kind, url.to_owned()));
        vec![("X-Test-Token".to_owned(), "secret-token".to_owned())]
    }))));

    let (_request, answers) = network.request(&Resource::new(Kind::Source, "localhost://temporary-error"));
    network.run();
    network.advance(Duration::from_secs(1));
    let answers = answers.lock();
    assert_eq!(2, answers.len());
    assert_eq!(None, answers[1].error);
    assert_eq!(b"Hello World!", data(&answers[1]));
    assert_eq!(vec![(Kind::Source, target.clone()), (Kind::Source, target)], *urls.lock());
}

/// Offline, a request for a resource the requester has a copy of waits for
/// the network quietly, and revalidates the copy once it is back.
#[test]
fn offline_a_requester_with_a_copy_keeps_it() {
    let mut network = hello();
    network.status.set(Status::Offline);
    let mut resource = resource("/test");
    resource.prior_etag = Some("a".to_owned());

    let (_request, answers) = network.request(&resource);
    network.run();
    assert!(answers.lock().is_empty(), "no error while offline");
    assert_eq!(Vec::<String>::new(), network.server.requested());

    network.status.set(Status::Online);
    network.run();
    let answers = answers.lock();
    assert_eq!(1, answers.len());
    assert_eq!(None, answers[0].error);
    let revalidated = network.server.requested_resources();
    assert_eq!(1, revalidated.len());
    assert_eq!(Some("a"), revalidated[0].prior_etag.as_deref());
}
