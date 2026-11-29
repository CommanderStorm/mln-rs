use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mln_engine::exec::pool::Pool;
use mln_engine::storage::response::Reason;
use mln_engine::storage::{FileSource, Resource, ResourceError, Responder, Response};

/// Loads a test's resources from the files of its suites' asset
/// directories, never from the network.
///
/// The file of a `local://<path>` or `http://localhost:2900/<path>` URL is
/// `<path>`, as on the style spec suite's test server. Any other URL's,
/// `<scheme>://<host>[:<port>]/<path>`, is `<host>/<path>`: a suite keeps
/// copies of the remote resources its tests load there. A query or
/// fragment isn't part of the file's path.
///
/// A missing zoom 1 tile of the `sparse204` tileset answers 204 No Content,
/// as on the style spec suite's test server, which the sparse tileset's
/// tests expect.
pub(crate) struct AssetFileSource {
    dirs: Arc<[PathBuf]>,
    pool: Pool,
}

impl AssetFileSource {
    /// Loads from the first of `dirs` that has a URL's file, on `pool`.
    #[must_use]
    pub(crate) fn new(dirs: Vec<PathBuf>, pool: Pool) -> Self {
        AssetFileSource { dirs: dirs.into(), pool }
    }
}

/// The file of `url` in the first of `dirs` that has it.
#[must_use]
pub(crate) fn asset_path(dirs: &[PathBuf], url: &str) -> Option<PathBuf> {
    let path = url_path(url)?;
    dirs.iter().map(|dir| dir.join(&path)).find(|file| file.is_file())
}

/// The relative path of `url`'s file.
fn url_path(url: &str) -> Option<String> {
    let Some(path) = url.strip_prefix("local://").or_else(|| url.strip_prefix("http://localhost:2900/")) else {
        let (host, path) = url.split_once("://")?.1.split_once('/')?;
        let host = host.split(':').next().unwrap_or_default();
        return url_path(&format!("local://{host}/{path}"));
    };
    let path = path.split(['?', '#']).next().unwrap_or_default().trim_start_matches("./");
    let path = percent_encoding::percent_decode_str(path).decode_utf8().ok()?;
    (!path.is_empty()).then(|| path.into_owned())
}

/// The file's bytes, or the `range` of them, both ends inclusive.
fn read(file: &Path, range: Option<(u64, u64)>) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(file)?;
    let mut data = Vec::new();
    match range {
        Some((start, end)) => {
            file.seek(SeekFrom::Start(start))?;
            file.take(end.saturating_sub(start).saturating_add(1)).read_to_end(&mut data)?;
        }
        None => {
            file.read_to_end(&mut data)?;
        }
    }
    Ok(data)
}

fn response(dirs: &[PathBuf], resource: &Resource) -> Response {
    let mut response = Response::new();
    let result = match asset_path(dirs, &resource.url) {
        Some(file) => read(&file, resource.data_range)
            .map_err(|e| ResourceError::new(Reason::Other, format!("{}: {e}", file.display()))),
        None if resource.url.contains("/sparse204/1-") => {
            response.no_content = true;
            return response;
        }
        None => Err(ResourceError::new(Reason::NotFound, format!("No asset of the test has {}", resource.url))),
    };
    match result {
        Ok(data) => response.data = Some(Arc::new(data)),
        Err(error) => response.error = Some(Box::new(error)),
    }
    response
}

impl FileSource for AssetFileSource {
    fn load(&self, resource: &Resource, responder: Responder) {
        let (dirs, resource) = (Arc::clone(&self.dirs), resource.clone());
        self.pool.spawn(move || {
            if !responder.is_cancelled() {
                responder.send(response(&dirs, &resource));
            }
        });
    }

    fn can_request(&self, _resource: &Resource) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_name_files_of_the_assets() {
        assert_eq!(
            url_path("local://glyphs/Noto%20Sans%20Regular/0-255.pbf").unwrap(),
            "glyphs/Noto Sans Regular/0-255.pbf"
        );
        assert_eq!(url_path("http://localhost:2900/tiles/0-0-0.mvt").unwrap(), "tiles/0-0-0.mvt");
        assert_eq!(url_path("local://glyphs/NotoCJK/0-255.pbf?ignore=x#y").unwrap(), "glyphs/NotoCJK/0-255.pbf");
        assert_eq!(
            url_path("https://demotiles.maplibre.org/debug-tiles/number/3.png").unwrap(),
            "demotiles.maplibre.org/debug-tiles/number/3.png"
        );
        assert_eq!(url_path("http://localhost:2901/nepal/13-1-2.mvt").unwrap(), "localhost/nepal/13-1-2.mvt");
        assert_eq!(url_path("./image/marker.png"), None);
        assert_eq!(url_path("local://"), None);
    }

    #[test]
    fn a_missing_sparse_tile_has_no_content() {
        let resource = Resource::image;
        let sparse = response(&[], &resource("local://tiles/sparse204/1-0-0.png"));
        assert!(sparse.no_content && sparse.error.is_none());
        let missing = response(&[], &resource("local://tiles/sparse204/2-0-0.png"));
        assert_eq!(missing.error.unwrap().reason, Reason::NotFound);
    }

    #[test]
    fn the_first_directory_with_the_file_wins() {
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(second.path().join("a.json"), "second").unwrap();
        std::fs::write(second.path().join("b.json"), "second").unwrap();
        std::fs::write(first.path().join("a.json"), "first").unwrap();
        let dirs = [first.path().to_path_buf(), second.path().to_path_buf()];
        assert_eq!(asset_path(&dirs, "local://a.json").unwrap(), first.path().join("a.json"));
        assert_eq!(asset_path(&dirs, "local://b.json").unwrap(), second.path().join("b.json"));
        assert_eq!(asset_path(&dirs, "local://c.json"), None);
    }
}
