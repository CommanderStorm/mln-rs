//! `NSURLSession` as the `HttpTransport` on Apple platforms: the system's
//! TLS, trust store, proxy settings and HTTP/2 instead of ureq's.
//!
//! The session follows redirects itself and has no URL cache (the ambient
//! cache is the file source's own). It sends the request headers the ureq
//! transport sends (`Range`, `If-None-Match` or `If-Modified-Since`,
//! `Accept`, `User-Agent`), plus `Accept-Encoding:
//! identity` with a `Range`, since a range of a compressed body can't be
//! decompressed. The response headers the file source reads go to the
//! `Transfer`; `NSHTTPURLResponse` joins a header's lines with commas.
//! Errors map to `Reason`s by their `NSURLErrorDomain` code, with the
//! `NSError`'s localized description as the message.
//!
//! The host's headers (`TransferRequest::headers`) go with the request too.
//! The session's delegate drops them from a redirect that leaves the origin,
//! restoring the transport's default `User-Agent`. It keeps the request's
//! `Accept`, which may be the host's in place of the transport's, as one of
//! its own.

#![expect(unsafe_code, reason = "Foundation through objc2 is the FFI here")]

use std::sync::Arc;

use block2::{DynBlock, RcBlock};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSInteger, NSMutableURLRequest, NSString, NSURL, NSURLErrorBadServerResponse,
    NSURLErrorCallIsActive, NSURLErrorCannotConnectToHost, NSURLErrorCannotFindHost, NSURLErrorDNSLookupFailed,
    NSURLErrorDataNotAllowed, NSURLErrorInternationalRoamingOff, NSURLErrorNetworkConnectionLost,
    NSURLErrorNotConnectedToInternet, NSURLErrorTimedOut, NSURLRequest, NSURLRequestCachePolicy, NSURLResponse,
    NSURLSession, NSURLSessionConfiguration, NSURLSessionDataTask, NSURLSessionDelegate, NSURLSessionTask,
    NSURLSessionTaskDelegate,
};
use parking_lot::Mutex;

use crate::storage::chrono::rfc1123;
use crate::storage::http_file_source::{
    HttpTransport, Transfer, TransferRequest, accept_header, range_header, same_origin, user_agent_header,
};
use crate::storage::response::{Reason, ResourceError};

/// How long a transfer may go without receiving data before it fails with
/// a timeout: bounds a stalled connection or handshake without capping a
/// slow download that still progresses (`NSURLSession`'s default is 60 s).
const IDLE_TIMEOUT_SECONDS: f64 = 30.0;

/// `MLNNetworkConfiguration`'s limit (`NSURLSession`'s default is 6).
const MAXIMUM_CONNECTIONS_PER_HOST: NSInteger = 8;

/// The response headers a `Response` reads.
const RESPONSE_HEADERS: [&str; 8] =
    ["Last-Modified", "ETag", "Cache-Control", "Expires", "Date", "Age", "Retry-After", "X-Rate-Limit-Reset"];

/// The request headers this transport copies across a cross-origin redirect.
/// `User-Agent` is restored separately to the transport's default so a host's
/// per-request `User-Agent` does not cross origins.
const OWN_HEADERS: [&str; 5] = ["Range", "Accept-Encoding", "If-None-Match", "If-Modified-Since", "Accept"];

define_class!(
    /// The session's delegate: drops the host's headers from a redirect to
    /// another origin and restores the transport's default `User-Agent`.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<str>]
    struct RedirectDelegate;

    unsafe impl NSObjectProtocol for RedirectDelegate {}

    unsafe impl NSURLSessionDelegate for RedirectDelegate {}

    unsafe impl NSURLSessionTaskDelegate for RedirectDelegate {
        #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
        fn will_perform_http_redirection(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionTask,
            response: &NSHTTPURLResponse,
            request: &NSURLRequest,
            completion_handler: &DynBlock<dyn Fn(*mut NSURLRequest)>,
        ) {
            let absolute =
                |url: Option<Retained<NSURL>>| url.and_then(|url| url.absoluteString()).map(|url| url.to_string());
            let (from, to) = (absolute(response.URL()), absolute(request.URL()));
            if let (Some(from), Some(to)) = (&from, &to)
                && same_origin(from, to)
            {
                completion_handler.call((std::ptr::from_ref(request).cast_mut(),));
                return;
            }
            match request.URL() {
                Some(url) => {
                    let redirect = NSMutableURLRequest::requestWithURL(&url);
                    for name in OWN_HEADERS {
                        let name = NSString::from_str(name);
                        if let Some(value) = request.valueForHTTPHeaderField(&name) {
                            redirect.setValue_forHTTPHeaderField(Some(&value), &name);
                        }
                    }
                    redirect.setValue_forHTTPHeaderField(
                        Some(&NSString::from_str(self.ivars())),
                        &NSString::from_str("User-Agent"),
                    );
                    completion_handler.call((Retained::as_ptr(&redirect).cast::<NSURLRequest>().cast_mut(),));
                }
                // Nil: the task finishes with the redirect itself.
                None => completion_handler.call((std::ptr::null_mut(),)),
            }
        }
    }
);

impl RedirectDelegate {
    fn new(user_agent: Arc<str>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(user_agent);
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// One `NSURLSession` for the file source's transfers, which run on the
/// session's own threads. Dropping the transport lets the transfers in
/// flight finish, then releases the session.
pub(crate) struct NSURLSessionTransport {
    session: Retained<NSURLSession>,
    user_agent: Arc<str>,
}

impl NSURLSessionTransport {
    pub(crate) fn new(user_agent: Arc<str>) -> Self {
        autoreleasepool(|_| {
            let configuration = NSURLSessionConfiguration::defaultSessionConfiguration();
            configuration.setURLCache(None);
            configuration.setRequestCachePolicy(NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData);
            configuration.setTimeoutIntervalForRequest(IDLE_TIMEOUT_SECONDS);
            configuration.setHTTPMaximumConnectionsPerHost(MAXIMUM_CONNECTIONS_PER_HOST);
            let delegate = RedirectDelegate::new(Arc::clone(&user_agent));
            // SAFETY: the session makes its own serial delegate queue, on
            // which the delegate and the completion handlers run.
            let session = unsafe {
                NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                    &configuration,
                    Some(ProtocolObject::from_ref(&*delegate)),
                    None,
                )
            };
            NSURLSessionTransport { session, user_agent }
        })
    }
}

impl Drop for NSURLSessionTransport {
    fn drop(&mut self) {
        // A session stays alive until it is invalidated.
        self.session.finishTasksAndInvalidate();
    }
}

impl HttpTransport for NSURLSessionTransport {
    fn start(&self, request: TransferRequest) {
        if request.is_cancelled() {
            return;
        }
        autoreleasepool(|_| {
            let Some(url_request) = url_request(&request, &self.user_agent) else {
                request.finish(Err(Box::new(ResourceError::new(Reason::Other, "Invalid URL"))));
                return;
            };

            // The task, for the cancel handler, which has to be set before
            // the completion block takes `request`.
            let slot = Arc::new(Mutex::new(TaskSlot::default()));
            request.set_cancel_handler({
                let slot = Arc::clone(&slot);
                move || {
                    let mut slot = slot.lock();
                    slot.cancelled = true;
                    if let Some(task) = slot.task.take() {
                        task.cancel();
                    }
                }
            });

            // The block is `Fn`, but the request finishes once.
            let pending = Mutex::new(Some(request));
            let completion =
                RcBlock::new(move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
                    let Some(request) = pending.lock().take() else {
                        return;
                    };
                    // SAFETY: NSURLSession passes each object, or nil, valid
                    // for the duration of the call.
                    let (data, response, error) = unsafe { (data.as_ref(), response.as_ref(), error.as_ref()) };
                    // After a cancel (NSURLErrorCancelled), `finish` drops
                    // the result.
                    request.finish(transfer(data, response, error));
                });
            // SAFETY: the block is Send, as NSURLSession calls it on its
            // delegate queue: it holds a `Mutex` of a `TransferRequest`.
            let task = unsafe { self.session.dataTaskWithRequest_completionHandler(&url_request, &completion) };
            {
                let mut slot = slot.lock();
                if slot.cancelled {
                    // Calls the completion block with NSURLErrorCancelled.
                    task.cancel();
                } else {
                    slot.task = Some(task.clone());
                }
            }
            task.resume();
        });
    }
}

/// A transfer's task, until its request is dropped.
#[derive(Default)]
struct TaskSlot {
    task: Option<Retained<NSURLSessionDataTask>>,
    cancelled: bool,
}

/// The request for `request`'s resource, with the headers it sends. `None`
/// when NSURL can't parse the URL.
fn url_request(request: &TransferRequest, user_agent: &str) -> Option<Retained<NSMutableURLRequest>> {
    let resource = request.resource();
    let url = NSURL::URLWithString(&NSString::from_str(&resource.url))?;
    let url_request = NSMutableURLRequest::requestWithURL(&url);
    let set_header = |name: &str, value: &str| {
        url_request.setValue_forHTTPHeaderField(Some(&NSString::from_str(value)), &NSString::from_str(name));
    };
    if let Some(range) = range_header(resource) {
        set_header("Range", &range);
        set_header("Accept-Encoding", "identity");
    }
    // If there's already a response, set the correct etags/modified headers to
    // make sure we are getting a 304 response if possible. This avoids
    // redownloading unchanged data.
    if let Some(prior_etag) = &resource.prior_etag {
        set_header("If-None-Match", prior_etag);
    } else if let Some(prior_modified) = resource.prior_modified {
        set_header("If-Modified-Since", &rfc1123(prior_modified));
    }
    if let Some(accept) = accept_header(resource, request.headers()) {
        set_header("Accept", accept);
    }
    if let Some(user_agent) = user_agent_header(user_agent, request.headers()) {
        set_header("User-Agent", user_agent);
    }
    for (name, value) in request.headers() {
        set_header(name, value);
    }
    Some(url_request)
}

/// The `Transfer` for what `NSURLSession`'s completion handler got.
fn transfer(
    data: Option<&NSData>,
    response: Option<&NSURLResponse>,
    error: Option<&NSError>,
) -> Result<Transfer, Box<ResourceError>> {
    if let Some(error) = error {
        return Err(Box::new(ResourceError::new(reason(error.code()), error.localizedDescription().to_string())));
    }
    let Some(response) = response.and_then(|response| response.downcast_ref::<NSHTTPURLResponse>()) else {
        return Err(Box::new(ResourceError::new(Reason::Other, "Response class is not NSHTTPURLResponse")));
    };
    let headers = RESPONSE_HEADERS
        .iter()
        .filter_map(|&name| {
            let value = response.valueForHTTPHeaderField(&NSString::from_str(name))?;
            Some((name.to_owned(), value.to_string()))
        })
        .collect();
    let status = i64::try_from(response.statusCode()).unwrap_or(0);
    let body = Ok(data.map(NSData::to_vec).unwrap_or_default());
    Ok(Transfer { status, headers, body, stale: false })
}

/// The `NSURLErrorDomain` codes that are `Reason::Connection`s.
const CONNECTION_ERRORS: [NSInteger; 9] = [
    NSURLErrorNetworkConnectionLost,
    NSURLErrorCannotFindHost,
    NSURLErrorCannotConnectToHost,
    NSURLErrorDNSLookupFailed,
    NSURLErrorNotConnectedToInternet,
    NSURLErrorInternationalRoamingOff,
    NSURLErrorCallIsActive,
    NSURLErrorDataNotAllowed,
    NSURLErrorTimedOut,
];

/// The `Reason` for an `NSURLErrorDomain` code.
fn reason(code: NSInteger) -> Reason {
    if code == NSURLErrorBadServerResponse {
        // 5xx errors
        Reason::Server
    } else if CONNECTION_ERRORS.contains(&code) {
        Reason::Connection
    } else {
        Reason::Other
    }
}
