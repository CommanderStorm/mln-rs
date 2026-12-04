#[cfg(not(target_family = "wasm"))]
use std::io;
#[cfg(not(target_family = "wasm"))]
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::exec::pool::Pool;
use crate::storage::constants::ASSET_PROTOCOL;
use crate::storage::file_source::FileSource;
#[cfg(not(target_family = "wasm"))]
use crate::storage::local_file_request::{path_from_utf8, read_range};
use crate::storage::request::Responder;
use crate::storage::resource::Resource;
use crate::storage::response::{Reason, ResourceError, Response};

fn accepts_url(url: &str) -> bool {
    url.starts_with(ASSET_PROTOCOL)
}

fn error_response(reason: Reason, message: impl Into<String>) -> Response {
    let mut response = Response::new();
    response.error = Some(Box::new(ResourceError::new(reason, message.into())));
    response
}

/// Rebuilds `relative` from normal path components only, rejecting `..`,
/// root/prefix components, backslashes, NUL bytes, and empty paths.
#[cfg(not(target_family = "wasm"))]
fn clean_relative_path(relative: &Path) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let bytes = part.as_encoded_bytes();
                if bytes.contains(&0) || bytes.contains(&b'\\') {
                    return None;
                }
                clean.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

/// The percent-decoded, normalized relative path of an `asset://` URL, with any
/// query, fragment, or leading `/` stripped.
#[cfg(not(target_family = "wasm"))]
fn url_relative_path(url: &str) -> Result<PathBuf, String> {
    let rest = url.strip_prefix(ASSET_PROTOCOL).ok_or_else(|| "Invalid asset URL".to_owned())?;
    let rest = rest.find(['?', '#']).map_or(rest, |end| &rest[..end]);
    let decoded: Vec<u8> = percent_encoding::percent_decode_str(rest.trim_start_matches('/')).collect();
    let path = path_from_utf8(&decoded)?;
    clean_relative_path(&path).ok_or_else(|| "Asset URL leaves the asset directory".to_owned())
}

/// The path within Android's `assets/` directory when `root` names
/// [`crate::storage::android::APP_ASSETS`] or a subdirectory under it.
#[cfg(any(target_os = "android", all(test, not(target_family = "wasm"))))]
pub(crate) fn android_asset_name(root: &str, clean: &Path) -> Option<Vec<u8>> {
    #[cfg(target_os = "android")]
    use crate::storage::android::APP_ASSETS;
    #[cfg(not(target_os = "android"))]
    const APP_ASSETS: &str = "/android_asset";

    let prefix =
        if root == APP_ASSETS { "" } else { root.strip_prefix(APP_ASSETS)?.strip_prefix('/')?.trim_matches('/') };
    let mut name = Vec::new();
    if !prefix.is_empty() {
        name.extend_from_slice(prefix.as_bytes());
    }
    for component in clean.components() {
        if let Component::Normal(part) = component {
            if !name.is_empty() {
                name.push(b'/');
            }
            name.extend_from_slice(part.as_encoded_bytes());
        }
    }
    Some(name)
}

#[cfg(not(target_family = "wasm"))]
fn read_confined(root: &Path, relative: &Path, data_range: Option<(u64, u64)>) -> Response {
    let display = relative.display();
    let canon_root = match std::fs::canonicalize(root) {
        Ok(path) => path,
        Err(error) => {
            let reason = if error.kind() == io::ErrorKind::NotFound { Reason::NotFound } else { Reason::Other };
            return error_response(reason, format!("Cannot open asset directory {}: {error}", root.display()));
        }
    };
    let canon_target = match std::fs::canonicalize(canon_root.join(relative)) {
        Ok(path) => path,
        Err(error) => {
            let reason = if error.kind() == io::ErrorKind::NotFound { Reason::NotFound } else { Reason::Other };
            return error_response(reason, format!("Cannot find asset {display}: {error}"));
        }
    };
    if !canon_target.starts_with(&canon_root) {
        return error_response(Reason::Other, format!("Asset URL leaves the asset directory: {display}"));
    }
    if std::fs::metadata(&canon_target).is_ok_and(|metadata| metadata.is_dir()) {
        return error_response(Reason::NotFound, format!("Cannot read directory {display}"));
    }
    match std::fs::File::open(&canon_target).and_then(|file| read_range(file, data_range)) {
        Ok(data) => {
            let mut response = Response::new();
            response.data = Some(Arc::new(data));
            response
        }
        Err(error) => error_response(Reason::Other, format!("Cannot read asset {display}: {error}")),
    }
}

/// The asset at an `asset://` URL under `root`, or its error.
fn asset_response(root: &str, resource: &Resource) -> Response {
    #[cfg(target_family = "wasm")]
    {
        let _ = root;
        if !accepts_url(&resource.url) {
            return error_response(Reason::Other, "Invalid asset URL");
        }
        error_response(Reason::Other, "Asset URLs are unavailable in the browser")
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let relative = match url_relative_path(&resource.url) {
            Ok(relative) => relative,
            Err(message) => return error_response(Reason::Other, message),
        };
        #[cfg(target_os = "android")]
        if let Some(name) = android_asset_name(root, &relative) {
            return crate::storage::android::asset_response(&name, resource.data_range);
        }
        read_confined(Path::new(root), &relative, resource.data_range)
    }
}

/// The `Asset` file source: `asset://` URLs, confined to an asset directory,
/// read on a thread pool. On Android, paths under
/// `crate::storage::android::APP_ASSETS` read from the app's `AssetManager`.
pub(crate) struct AssetFileSource {
    root: Arc<str>,
    pool: Pool,
}

impl AssetFileSource {
    /// Loads `asset://` URLs from the directory `asset_path`, on `pool`.
    #[must_use]
    pub(crate) fn new(asset_path: &str, pool: Pool) -> Self {
        AssetFileSource { root: asset_path.into(), pool }
    }
}

impl FileSource for AssetFileSource {
    fn load(&self, resource: &Resource, responder: Responder) {
        let (root, resource) = (Arc::clone(&self.root), resource.clone());
        self.pool.spawn(move || {
            if !responder.is_cancelled() {
                responder.send(asset_response(&root, &resource));
            }
        });
    }

    fn can_request(&self, resource: &Resource) -> bool {
        accepts_url(&resource.url)
    }
}
