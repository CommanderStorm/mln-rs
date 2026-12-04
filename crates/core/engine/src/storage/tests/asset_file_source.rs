use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use parking_lot::Mutex;

use super::{answer, fixture, temp_path};
use crate::storage::asset_file_source::{AssetFileSource, android_asset_name};
use crate::storage::file_source::{FileSource, FileSourceExt};
use crate::storage::request::Request;
use crate::storage::resource::{Kind, Resource};
use crate::storage::response::{Reason, Response};

fn asset_file_source() -> AssetFileSource {
    AssetFileSource::new(fixture("storage/assets").to_str().unwrap(), super::pool())
}

fn outcome(res: &Response) -> Result<&str, Reason> {
    match (&res.error, &res.data) {
        (None, Some(data)) => Ok(std::str::from_utf8(data).unwrap()),
        (Some(error), None) => Err(error.reason),
        _ => panic!("{res:?}"),
    }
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
    let cases: [Case; 20] = [
        ("asset://empty", None, Ok("")),
        ("asset://nonempty", None, Ok("content is here\n")),
        ("asset:///nonempty", None, Ok("content is here\n")),
        ("asset://./nonempty", None, Ok("content is here\n")),
        ("asset://%6eonempty", None, Ok("content is here\n")),
        ("asset://nonempty?v=1#frag", None, Ok("content is here\n")),
        ("asset://nonempty", Some((4, 12)), Ok("ent is he")),
        ("asset://nonempty", Some((12, 4)), Err(Reason::Other)),
        ("asset://does_not_exist", None, Err(Reason::NotFound)),
        ("asset://directory", None, Err(Reason::NotFound)),
        ("test://wrong-scheme", None, Err(Reason::Other)),
        ("asset://", None, Err(Reason::Other)),
        ("asset:///", None, Err(Reason::Other)),
        // Paths that try to leave the asset directory, even to a file that exists.
        ("asset://../mbtiles/geography-class-png.mbtiles", None, Err(Reason::Other)),
        ("asset://%2e%2e/mbtiles/geography-class-png.mbtiles", None, Err(Reason::Other)),
        ("asset://directory/../../mbtiles/geography-class-png.mbtiles", None, Err(Reason::Other)),
        ("asset://..%2fmbtiles/geography-class-png.mbtiles", None, Err(Reason::Other)),
        ("asset://..%5cmbtiles%5cgeography-class-png.mbtiles", None, Err(Reason::Other)),
        ("asset://nonempty%00", None, Err(Reason::Other)),
        ("asset://%2fetc/passwd", None, Err(Reason::Other)),
    ];
    let fs = asset_file_source();
    for (url, range, expected) in cases {
        let mut resource = Resource::new(Kind::Unknown, url);
        resource.data_range = range;
        assert_eq!(expected, outcome(&answer(&fs, &resource)), "{url} {range:?}");
    }
}

/// Nested, percent-encoded, and non-ASCII resource paths (such as Compose
/// Multiplatform `composeResources/` and fontstack/sprite URLs) load under
/// the asset directory, while an empty or missing root fails.
#[test]
fn nested_encoded_resource_paths_load_and_missing_root_fails() {
    let temp = temp_path("asset-nested");
    let root = PathBuf::from(&*temp);
    let paths = [
        ("composeResources/org.maplibre.compose.demoapp.generated.resources/files/styles/colorful.json", "{}"),
        ("glyphs/Noto Sans Regular/0-255.pbf", "glyphs"),
        ("ké 地図/スタイル.json", "unicode"),
    ];
    for (rel, body) in paths {
        let full = root.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, body).unwrap();
    }

    let fs = AssetFileSource::new(root.to_str().unwrap(), super::pool());
    let cases = [
        ("asset://composeResources/org.maplibre.compose.demoapp.generated.resources/files/styles/colorful.json", "{}"),
        ("asset://glyphs/Noto%20Sans%20Regular/0-255.pbf", "glyphs"),
        ("asset://k%C3%A9%20%E5%9C%B0%E5%9B%B3/%E3%82%B9%E3%82%BF%E3%82%A4%E3%83%AB.json?v=1", "unicode"),
    ];
    for (url, expected) in cases {
        assert_eq!(Ok(expected), outcome(&answer(&fs, &Resource::style(url))), "{url}");
    }

    // An empty or nonexistent asset_path does not resolve against `/`.
    let empty_root = AssetFileSource::new("", super::pool());
    assert_eq!(Err(Reason::NotFound), outcome(&answer(&empty_root, &Resource::style("asset://nonempty"))));
    let existing = root.join("glyphs/Noto Sans Regular/0-255.pbf");
    let url = format!("asset://{}", existing.to_string_lossy().replace(' ', "%20"));
    assert!(outcome(&answer(&empty_root, &Resource::style(&url))).is_err(), "{url}");

    let missing_root = AssetFileSource::new(root.join("no_such_dir").to_str().unwrap(), super::pool());
    assert_eq!(Err(Reason::NotFound), outcome(&answer(&missing_root, &Resource::style("asset://style.json"))));
}

/// A symlink staying within the asset directory loads; one pointing outside it
/// is rejected.
#[cfg(unix)]
#[test]
fn symlinks_stay_confined_to_the_asset_directory() {
    use std::os::unix::fs::symlink;

    let temp = temp_path("asset-symlinks");
    let base = PathBuf::from(&*temp);
    let root = base.join("assets");
    std::fs::create_dir_all(&root).unwrap();
    let inside = root.join("inside.txt");
    let outside = base.join("secret.txt");
    std::fs::write(&inside, "inside").unwrap();
    std::fs::write(&outside, "secret").unwrap();
    symlink("inside.txt", root.join("ok_link")).unwrap();
    symlink(&outside, root.join("escape_link")).unwrap();

    let fs = AssetFileSource::new(root.to_str().unwrap(), super::pool());
    assert_eq!(Ok("inside"), outcome(&answer(&fs, &Resource::style("asset://ok_link"))));
    assert_eq!(Err(Reason::Other), outcome(&answer(&fs, &Resource::style("asset://escape_link"))));
}

#[test]
fn android_asset_name_maps_paths_under_app_assets_only() {
    assert_eq!(
        Some(b"composeResources/files/style.json".to_vec()),
        android_asset_name("/android_asset", Path::new("composeResources/files/style.json")),
    );
    assert_eq!(Some(b"maps/style.json".to_vec()), android_asset_name("/android_asset/maps/", Path::new("style.json")),);
    assert_eq!(None, android_asset_name("/data/user/0/app/files", Path::new("style.json")));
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
