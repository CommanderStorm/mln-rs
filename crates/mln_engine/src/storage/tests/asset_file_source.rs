use std::sync::{Arc, mpsc};

use parking_lot::Mutex;

use super::{answer, fixture};
use crate::storage::asset_file_source::AssetFileSource;
use crate::storage::file_source::{FileSource, FileSourceExt};
use crate::storage::request::Request;
use crate::storage::resource::{Kind, Resource};
use crate::storage::response::{Reason, Response};

fn asset_file_source() -> AssetFileSource {
    AssetFileSource::new(fixture("storage/assets").to_str().unwrap(), super::pool())
}

#[test]
fn it_loads_asset_urls() {
    let fs = asset_file_source();
    for url in ["asset://empty", "asset:///test"] {
        assert!(fs.can_request(&Resource::style(url)), "{url}");
    }
    for url in ["assds://foo", "asset:", "style.json", ""] {
        assert!(!fs.can_request(&Resource::style(url)), "{url}");
    }
}

/// An asset's bytes, or the range of them asked for; or an error.
#[test]
fn an_asset_url_answers_with_the_assets_bytes_or_an_error() {
    type Case = (&'static str, Option<(u64, u64)>, Result<&'static str, Reason>);
    let cases: [Case; 7] = [
        ("asset://empty", None, Ok("")),
        ("asset://nonempty", None, Ok("content is here\n")),
        ("asset://%6eonempty", None, Ok("content is here\n")),
        ("asset://nonempty", Some((4, 12)), Ok("ent is he")),
        ("asset://does_not_exist", None, Err(Reason::NotFound)),
        ("asset://directory", None, Err(Reason::NotFound)),
        ("test://wrong-scheme", None, Err(Reason::Other)),
    ];
    let fs = asset_file_source();
    for (url, range, expected) in cases {
        let mut resource = Resource::new(Kind::Unknown, url);
        resource.data_range = range;
        let res = answer(&fs, &resource);
        let outcome = match (&res.error, &res.data) {
            (None, Some(data)) => Ok(std::str::from_utf8(data).unwrap()),
            (Some(error), None) => Err(error.reason),
            _ => panic!("{url}: {res:?}"),
        };
        assert_eq!(expected, outcome, "{url} {range:?}");
    }
}

/// A chain of requests for an asset, each made by the answer to the one
/// before, on the thread that answered it.
struct Chain {
    fs: Arc<AssetFileSource>,
    left: Mutex<u32>,
    request: Mutex<Option<Request>>,
    done: mpsc::Sender<Vec<Response>>,
    wrong: Mutex<Vec<Response>>,
}

impl Chain {
    fn request(self: &Arc<Self>) {
        let this = Arc::clone(self);
        // Held while the request starts, so that its answer's next request
        // takes its place only after it is stored.
        let mut slot = self.request.lock();
        *slot = Some(self.fs.request(&Resource::new(Kind::Unknown, "asset://nonempty"), move |res: Response| {
            if res.error.is_some() || res.data.as_deref().map(Vec::as_slice) != Some(b"content is here\n") {
                this.wrong.lock().push(res);
            }
            let mut left = this.left.lock();
            *left -= 1;
            if *left == 0 {
                let _ = this.done.send(std::mem::take(&mut this.wrong.lock()));
            } else {
                drop(left);
                this.request();
            }
        }));
    }
}

#[test]
fn requests_from_many_threads_and_from_answers_are_all_answered() {
    let fs = Arc::new(asset_file_source());
    let (done, finished) = mpsc::channel();
    let chains: Vec<_> = (0..8)
        .map(|_| {
            Arc::new(Chain {
                fs: Arc::clone(&fs),
                left: Mutex::new(50),
                request: Mutex::new(None),
                done: done.clone(),
                wrong: Mutex::default(),
            })
        })
        .collect();
    std::thread::scope(|s| {
        for chain in &chains {
            s.spawn(|| chain.request());
        }
    });
    for _ in &chains {
        assert_eq!(Vec::<Response>::new(), finished.recv().unwrap());
    }
    for chain in &chains {
        chain.request.lock().take();
    }
}
