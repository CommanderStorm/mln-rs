// The HTTP client against a local HTTP server (httpmock), and over a
// transport of the test's that holds its transfers.

use std::sync::Arc;

use httpmock::MockServer;
use parking_lot::Mutex;

use super::answer;
use crate::storage::chrono::{Timestamp, now, rfc1123};
use crate::storage::file_source::FileSourceExt as _;
use crate::storage::http_file_source::{HTTPFileSource, HttpTransport, Transfer, TransferRequest, same_origin};
use crate::storage::http_header_transform::HttpHeaderTransform;
use crate::storage::resource::{Kind, LoadingMethod, Resource, TileFormat};
use crate::storage::response::{Reason, Response};

fn http_file_source() -> HTTPFileSource {
    HTTPFileSource::new()
}

fn data(res: &Response) -> &[u8] {
    res.data.as_deref().map(Vec::as_slice).expect("data")
}

/// What a response carries: its data, and whether it has no content or is
/// a tile that wasn't found; or its error.
#[derive(Debug, PartialEq)]
enum Outcome<'a> {
    Data(&'a str),
    NoContent { tile_not_found: bool },
    Error(Reason, &'a str),
}

#[test]
fn a_status_becomes_data_no_content_or_an_error() {
    let cases = [
        (200, Kind::Unknown, "Hello World!", Outcome::Data("Hello World!")),
        (200, Kind::Unknown, "", Outcome::Data("")),
        (204, Kind::Unknown, "", Outcome::NoContent { tile_not_found: false }),
        (404, Kind::Tile, "", Outcome::NoContent { tile_not_found: true }),
        (404, Kind::Unknown, "", Outcome::Error(Reason::NotFound, "HTTP status code 404")),
        (500, Kind::Unknown, "Server Error!", Outcome::Error(Reason::Server, "HTTP status code 500")),
    ];
    for (status, kind, body, expected) in cases {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method("GET").path("/test");
            then.status(status).body(body);
        });

        let res = answer(&http_file_source(), &Resource::new(kind, server.url("/test")));
        let outcome = match (&res.error, &res.data) {
            (Some(error), None) => Outcome::Error(error.reason, &error.message),
            (None, Some(data)) if !res.no_content => Outcome::Data(std::str::from_utf8(data).unwrap()),
            (None, None) if res.no_content => Outcome::NoContent { tile_not_found: res.tile_not_found },
            _ => panic!("{status}: {res:?}"),
        };
        assert_eq!(expected, outcome, "{status} {kind:?}");
        if res.error.is_some() {
            assert_eq!(None, res.caching.expires, "an error has no caching rules: {status}");
        } else {
            // Without caching headers, a response is stale at once.
            assert!(res.caching.expires.is_some_and(|expires| expires <= now()), "{status}");
            assert!(!res.caching.must_revalidate && res.modified.is_none() && res.etag.is_none(), "{status}");
        }
    }
}

/// Keeps the transfers it starts, for the test to finish.
#[derive(Default)]
struct Held(Mutex<Vec<TransferRequest>>);

impl HttpTransport for Held {
    fn start(&self, request: TransferRequest) {
        self.0.lock().push(request);
    }
}

/// A request dropped while its transfer is in flight is never answered;
/// the source goes on answering others.
#[test]
fn a_dropped_request_is_not_answered() {
    let held = Arc::new(Held::default());
    let fs = HTTPFileSource::with_transport(Arc::<Held>::clone(&held));
    let resource = Resource::new(Kind::Unknown, "http://example.invalid/test".to_owned());
    let (answered, answers) = std::sync::mpsc::channel();
    let dropped = fs.request(&resource, {
        let answered = answered.clone();
        move |res| {
            let _ = answered.send(("dropped", res));
        }
    });
    let _kept = fs.request(&resource, move |res| {
        let _ = answered.send(("kept", res));
    });
    drop(dropped);

    // `finish` sends to the callback on this thread, so every answer is in
    // once the transfers have finished.
    let transfers = std::mem::take(&mut *held.0.lock());
    assert_eq!(2, transfers.len());
    for transfer in transfers {
        let body = Ok(b"Hello World!".to_vec());
        transfer.finish(Ok(Transfer { status: 200, headers: Vec::new(), body, stale: false }));
    }
    let answers: Vec<_> = answers.try_iter().map(|(request, res)| (request, res.data)).collect();
    assert_eq!(vec![("kept", Some(Arc::new(b"Hello World!".to_vec())))], answers);
}

#[test]
fn a_range_request_returns_its_bytes() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method("GET").path("/test").header("Range", "bytes=3-8");
        then.status(206).header("Content-Range", "bytes 3-8/12").body("lo Wor");
    });
    let mut resource = Resource::new(Kind::Unknown, server.url("/test"));
    resource.data_range = Some((3, 8));

    let res = answer(&http_file_source(), &resource);
    assert_eq!((None, b"lo Wor".as_slice()), (res.error.clone(), data(&res)));
}

#[test]
fn a_response_takes_its_validators_and_expiry_from_its_headers() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method("GET").path("/test");
        then.status(200)
            .header("Last-Modified", rfc1123(Timestamp::from_secs(1_420_794_326)))
            .header("Expires", rfc1123(Timestamp::from_secs(2_000_000_000)))
            .header("ETag", "foo")
            .body("Hello World!");
    });

    let res = answer(&http_file_source(), &Resource::new(Kind::Unknown, server.url("/test")));
    assert_eq!((None, b"Hello World!".as_slice()), (res.error.clone(), data(&res)));
    let expires = res.caching.expires.expect("expires").secs_since_epoch();
    assert!((expires - 2_000_000_000).abs() < 2, "expires at the Expires date");
    assert_eq!((Some(Timestamp::from_secs(1_420_794_326)), Some("foo")), (res.modified, res.etag.as_deref()));
}

const TOKEN_HEADER: &str = "X-Test-Token";
const TOKEN_VALUE: &str = "secret-token";

/// Adds the token header to every request, recording the kind and URL of
/// each.
fn token_transform(seen: Arc<Mutex<Vec<(Kind, String)>>>) -> HttpHeaderTransform {
    HttpHeaderTransform::new(Some(Arc::new(move |kind: Kind, url: &str| {
        seen.lock().push((kind, url.to_owned()));
        vec![(TOKEN_HEADER.to_owned(), TOKEN_VALUE.to_owned())]
    })))
}

/// Loads `url` with `fs`, and returns the response.
fn load_once(fs: &HTTPFileSource, kind: Kind, url: String) -> Response {
    answer(fs, &Resource::new(kind, url))
}

#[test]
fn a_header_transform_adds_headers_until_cleared() {
    let server = MockServer::start();
    let with_token = server.mock(|when, then| {
        when.method("GET").path("/with-token.json").header(TOKEN_HEADER, TOKEN_VALUE);
        then.status(200).body("with token");
    });
    let after_clear = server.mock(|when, then| {
        when.method("GET").path("/after-clear.json").header_missing(TOKEN_HEADER);
        then.status(200).body("after clear");
    });
    let mut fs = http_file_source();
    let seen = Arc::new(Mutex::new(Vec::new()));
    fs.set_http_header_transform(token_transform(Arc::clone(&seen)));

    let res = load_once(&fs, Kind::Style, server.url("/with-token.json"));
    assert_eq!(None, res.error);
    assert_eq!(b"with token", data(&res));
    assert_eq!(vec![(Kind::Style, server.url("/with-token.json"))], *seen.lock());

    fs.set_http_header_transform(HttpHeaderTransform::default());
    let res = load_once(&fs, Kind::Style, server.url("/after-clear.json"));
    assert_eq!(None, res.error);
    assert_eq!(b"after clear", data(&res));
    assert_eq!(1, seen.lock().len());
    with_token.assert_calls(1);
    after_clear.assert_calls(1);
}

#[test]
fn a_redirect_keeps_headers_only_within_the_origin() {
    let other = MockServer::start();
    let elsewhere = other.mock(|when, then| {
        when.method("GET").path("/elsewhere.json").header_missing(TOKEN_HEADER);
        then.status(200).body("elsewhere");
    });
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method("GET").path("/same-origin.json").header(TOKEN_HEADER, TOKEN_VALUE);
        then.status(302).header("Location", "/redirected.json");
    });
    let redirected = server.mock(|when, then| {
        when.method("GET").path("/redirected.json").header(TOKEN_HEADER, TOKEN_VALUE);
        then.status(200).body("redirected");
    });
    server.mock(|when, then| {
        when.method("GET").path("/cross-origin.json").header(TOKEN_HEADER, TOKEN_VALUE);
        then.status(302).header("Location", other.url("/elsewhere.json"));
    });
    let mut fs = http_file_source();
    fs.set_http_header_transform(token_transform(Arc::default()));

    let res = load_once(&fs, Kind::Style, server.url("/same-origin.json"));
    assert_eq!(None, res.error);
    assert_eq!(b"redirected", data(&res));
    redirected.assert_calls(1);

    let res = load_once(&fs, Kind::Style, server.url("/cross-origin.json"));
    assert_eq!(None, res.error);
    assert_eq!(b"elsewhere", data(&res));
    elsewhere.assert_calls(1);
}

const MLT_ACCEPT: &str = "application/vnd.maplibre-tile, */*;q=0.1";

fn mlt_tile(url: &str) -> Resource {
    Resource::tile(url, 1.0, 0, 0, 0, mln_style::tileset::Scheme::Xyz, TileFormat::Mlt, LoadingMethod::ALL)
}

#[test]
fn a_tile_accepts_its_format_past_a_redirect_that_drops_the_hosts_headers() {
    let other = MockServer::start();
    let elsewhere = other.mock(|when, then| {
        when.method("GET").path("/elsewhere.mlt").header("Accept", MLT_ACCEPT).header_missing(TOKEN_HEADER);
        then.status(200).body("elsewhere");
    });
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method("GET").path("/tile.mlt").header("Accept", MLT_ACCEPT).header(TOKEN_HEADER, TOKEN_VALUE);
        then.status(302).header("Location", other.url("/elsewhere.mlt"));
    });
    let mut fs = http_file_source();
    fs.set_http_header_transform(token_transform(Arc::default()));

    let res = answer(&fs, &mlt_tile(&server.url("/tile.mlt")));
    assert_eq!(None, res.error);
    assert_eq!(b"elsewhere", data(&res));
    elsewhere.assert_calls(1);
}

#[test]
fn a_hosts_accept_replaces_a_tiles() {
    let server = MockServer::start();
    let custom = server.mock(|when, then| {
        when.method("GET").path("/tile.mlt").header("Accept", "application/x-custom");
        then.status(200).body("custom");
    });
    let mut fs = http_file_source();
    fs.set_http_header_transform(HttpHeaderTransform::new(Some(Arc::new(|_: Kind, _: &str| {
        vec![("Accept".to_owned(), "application/x-custom".to_owned())]
    }))));

    let res = answer(&fs, &mlt_tile(&server.url("/tile.mlt")));
    assert_eq!(None, res.error);
    assert_eq!(b"custom", data(&res));
    custom.assert_calls(1);
}

#[test]
fn user_agent_defaults_follow_redirects_and_transforms_stay_same_origin() {
    let other = MockServer::start();
    let elsewhere = other.mock(|when, then| {
        when.method("GET").path("/elsewhere.json").header("User-Agent", "RuntimeApp/1.0");
        then.status(200).body("elsewhere");
    });
    let server = MockServer::start();
    let direct = server.mock(|when, then| {
        when.method("GET").path("/default.json").header("User-Agent", "RuntimeApp/1.0");
        then.status(200).body("default");
    });
    server.mock(|when, then| {
        when.method("GET").path("/same-origin.json").header("User-Agent", "OverrideApp/2.0");
        then.status(302).header("Location", "/redirected.json");
    });
    let redirected = server.mock(|when, then| {
        when.method("GET").path("/redirected.json").header("User-Agent", "OverrideApp/2.0");
        then.status(200).body("redirected");
    });
    server.mock(|when, then| {
        when.method("GET").path("/cross-origin.json").header("User-Agent", "OverrideApp/2.0");
        then.status(302).header("Location", other.url("/elsewhere.json"));
    });

    let mut fs = HTTPFileSource::with_user_agent(Arc::from("RuntimeApp/1.0"));
    let res = load_once(&fs, Kind::Style, server.url("/default.json"));
    assert_eq!(None, res.error);
    assert_eq!(b"default", data(&res));
    direct.assert_calls(1);

    fs.set_http_header_transform(HttpHeaderTransform::new(Some(Arc::new(|_: Kind, _: &str| {
        vec![("User-Agent".to_owned(), "OverrideApp/2.0".to_owned())]
    }))));
    let res = load_once(&fs, Kind::Style, server.url("/same-origin.json"));
    assert_eq!(None, res.error);
    assert_eq!(b"redirected", data(&res));
    redirected.assert_calls(1);

    let res = load_once(&fs, Kind::Style, server.url("/cross-origin.json"));
    assert_eq!(None, res.error);
    assert_eq!(b"elsewhere", data(&res));
    elsewhere.assert_calls(1);
}

#[test]
fn origins_compare_scheme_host_and_effective_port() {
    assert!(same_origin("https://EXAMPLE.test/a", "https://example.test:443/b"));
    assert!(same_origin("http://example.test?a", "http://user@example.test:80#b"));
    assert!(same_origin("http://[::1]:8080/a", "http://[::1]:8080/b"));
    assert!(!same_origin("http://example.test/a", "https://example.test/b"));
    assert!(!same_origin("https://example.test/a", "https://other.test/b"));
    assert!(!same_origin("https://example.test:444/a", "https://example.test/b"));
    assert!(!same_origin("http://[::1]:8080/a", "http://[::1]:8081/b"));
    assert!(!same_origin("file:///a", "file:///a"));
    assert!(!same_origin("http:///a", "http:///a"));
}

/// A 503 is a server error that waits for its `Retry-After`, and a 408 a
/// connection error, which the online file source retries.
#[test]
fn unavailable_and_request_timeout_are_retried() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method("GET").path("/unavailable");
        then.status(503).header("Retry-After", "120");
    });
    server.mock(|when, then| {
        when.method("GET").path("/timeout");
        then.status(408);
    });
    let fs = http_file_source();

    let res = load_once(&fs, Kind::Tile, server.url("/unavailable"));
    let error = res.error.expect("error");
    assert_eq!(Reason::Server, error.reason);
    let retry_after = error.retry_after.expect("retry after").secs_since_epoch() - now().secs_since_epoch();
    assert!((118..=120).contains(&retry_after), "{retry_after}");

    let res = load_once(&fs, Kind::Tile, server.url("/timeout"));
    assert_eq!(Reason::Connection, res.error.expect("error").reason);
}

/// A request with a prior copy asks the server whether it changed: by its
/// `ETag` if it has one, else by its modification date.
#[test]
fn a_request_with_a_prior_copy_is_conditional() {
    let modified = Timestamp::from_secs(1_420_070_400);
    let server = MockServer::start();
    let by_etag = server.mock(|when, then| {
        when.method("GET").path("/etag").header("If-None-Match", "\"v1\"").header_missing("If-Modified-Since");
        then.status(304);
    });
    let by_date = server.mock(|when, then| {
        when.method("GET")
            .path("/modified")
            .header("If-Modified-Since", rfc1123(modified))
            .header_missing("If-None-Match");
        then.status(304);
    });
    let fs = http_file_source();

    let mut resource = Resource::new(Kind::Unknown, server.url("/etag"));
    resource.prior_etag = Some("\"v1\"".to_owned());
    resource.prior_modified = Some(modified);
    let res = answer(&fs, &resource);
    assert_eq!(None, res.error);
    assert!(res.not_modified);
    by_etag.assert_calls(1);

    let mut resource = Resource::new(Kind::Unknown, server.url("/modified"));
    resource.prior_modified = Some(modified);
    let res = answer(&fs, &resource);
    assert_eq!(None, res.error);
    assert!(res.not_modified);
    by_date.assert_calls(1);
}

/// A refused connection is a connection error, which the online file
/// source retries with a backoff.
#[test]
fn a_refused_connection_is_a_connection_error() {
    // Port 1 is reserved, and nothing listens on it: a freed ephemeral
    // port could be taken by another test's server before the dial.
    let res = load_once(&http_file_source(), Kind::Unknown, "http://127.0.0.1:1/test".to_owned());
    let error = res.error.expect("error");
    assert_eq!(Reason::Connection, error.reason);
    assert!(res.data.is_none());
}
