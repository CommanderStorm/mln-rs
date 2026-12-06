// The map's image decoding. Where an image arrives, the map calls `decode`,
// which hands the bytes to the platform's decoder: `decode_image` on the
// calling thread natively, and the browser's on wasm, which answers later
// from the event loop, on the thread that asked. A tile's job decodes its
// image from the payload it arrived in (`decode_payload`), which in a tile
// worker's wasm instance is a JS array that goes to the browser's decoder
// as it is; a raster tile's image stays the browser's `ImageBitmap`
// (`decode_raster`).

use mln_style::bitmap::{PremultipliedImage, UnassociatedImage};
use mln_style::error::Error;
use mln_style::size::Size;
use mln_wire::payload::Payload;

use crate::image::image::{ImageType, UNSUPPORTED, image_type};
use crate::image::premultiply::premultiply;
use crate::tile_store::raster::RasterImage;

/// An image's encoded bytes, where they are.
#[derive(Clone, Copy)]
pub(crate) enum Source<'a> {
    Memory(&'a [u8]),
    /// In a JS array.
    #[cfg(target_family = "wasm")]
    Host(&'a mln_wire::host_bytes::HostBytes),
}

impl<'a> Source<'a> {
    /// The bytes of `payload`; none of a bitmap.
    #[cfg_attr(not(target_family = "wasm"), expect(clippy::unnecessary_wraps, reason = "only wasm has bitmaps"))]
    fn of(payload: &'a Payload) -> Option<Self> {
        match payload {
            Payload::Bytes(bytes) => Some(Source::Memory(bytes)),
            Payload::Shared(bytes) => Some(Source::Memory(bytes)),
            #[cfg(target_family = "wasm")]
            Payload::Host(bytes) => Some(Source::Host(bytes)),
            #[cfg(target_family = "wasm")]
            Payload::Bitmap(_) => None,
        }
    }

    /// The type of image the bytes are, by their first bytes.
    fn kind(self) -> Option<ImageType> {
        match self {
            Source::Memory(bytes) => image_type(bytes),
            #[cfg(target_family = "wasm")]
            Source::Host(bytes) => {
                let mut head = [0; 16];
                let len = bytes.len().min(head.len());
                let array = bytes.array()?;
                array.subarray(0, len as u32).copy_to(&mut head[..len]);
                image_type(&head[..len])
            }
        }
    }

    /// The bytes in memory.
    #[cfg(not(target_family = "wasm"))]
    fn bytes(self) -> &'a [u8] {
        match self {
            Source::Memory(bytes) => bytes,
        }
    }
}

/// What `decode_image` returns.
pub(crate) type DecodeResult = Result<PremultipliedImage, Error>;

/// Where a decoder's result goes.
#[cfg(target_family = "wasm")]
pub(crate) type DecodeDone = Box<dyn FnOnce(DecodeResult)>;

/// A platform's image decoder.
#[cfg(target_family = "wasm")]
pub(crate) trait ImageDecoder: Send + Sync {
    /// Decodes `data`, an image of type `kind`, as `decode_image` does
    /// (premultiplied RGBA8, or an invalid-argument error for data that
    /// doesn't decode), and calls `done` with the result exactly once: before returning, or
    /// later on the calling thread.
    fn decode(&self, data: Source<'_>, kind: ImageType, done: DecodeDone);
}

/// Decodes `data`, handing the result to `done`: before returning, or later
/// on the calling thread. Data of no type `decode_image` recognizes fails
/// before returning, with its error.
pub(crate) fn decode(data: &[u8], done: impl FnOnce(DecodeResult) + 'static) {
    decode_source(Source::Memory(data), done);
}

/// Decodes the bytes of `data` as `decode` does.
pub(crate) fn decode_payload(data: &Payload, done: impl FnOnce(DecodeResult) + 'static) {
    match Source::of(data) {
        Some(source) => decode_source(source, done),
        None => done(Err(Error::unsupported(UNSUPPORTED))),
    }
}

fn decode_source(data: Source<'_>, done: impl FnOnce(DecodeResult) + 'static) {
    let Some(kind) = data.kind() else {
        done(Err(Error::unsupported(UNSUPPORTED)));
        return;
    };
    platform_decode(data, kind, done);
}

/// Decodes a raster tile's image, the bytes of `data`, as `decode_payload`
/// does, into what its texture uploads: in the browser, an `ImageBitmap` of
/// premultiplied texels, which stay out of wasm memory, unless `pixels`;
/// elsewhere, and with `pixels`, the texels.
pub(crate) fn decode_raster(data: &Payload, pixels: bool, done: impl FnOnce(Result<RasterImage, Error>) + 'static) {
    let Some((source, kind)) = Source::of(data).and_then(|source| Some((source, source.kind()?))) else {
        done(Err(Error::unsupported(UNSUPPORTED)));
        return;
    };
    #[cfg(target_family = "wasm")]
    if !pixels {
        crate::image::browser_decoder::BrowserDecoder::decode_bitmap(source, kind, Box::new(done));
        return;
    }
    #[cfg(not(target_family = "wasm"))]
    let _ = pixels;
    platform_decode(source, kind, move |image| done(image.map(RasterImage::from)));
}

/// Decodes `data` into RGBA8 pixels, either premultiplied or straight alpha.
pub(crate) fn decode_rgba(
    data: &[u8],
    premultiplied: bool,
    done: impl FnOnce(Result<(Size, Vec<u8>), Error>) + 'static,
) {
    let Some(kind) = image_type(data) else {
        done(Err(Error::unsupported(UNSUPPORTED)));
        return;
    };
    platform_decode_straight(data, kind, move |result| {
        done(result.map(|image| {
            if premultiplied {
                let image = premultiply(image);
                (image.size, image.data)
            } else {
                (image.size, image.data)
            }
        }));
    });
}

#[cfg(not(target_family = "wasm"))]
fn platform_decode(data: Source<'_>, _kind: ImageType, done: impl FnOnce(DecodeResult)) {
    done(crate::image::image::decode_image(data.bytes()));
}

#[cfg(target_family = "wasm")]
fn platform_decode(data: Source<'_>, kind: ImageType, done: impl FnOnce(DecodeResult) + 'static) {
    crate::image::browser_decoder::BrowserDecoder.decode(data, kind, Box::new(done));
}

#[cfg(not(target_family = "wasm"))]
fn platform_decode_straight(data: &[u8], _kind: ImageType, done: impl FnOnce(Result<UnassociatedImage, Error>)) {
    done(crate::image::image::decode_image_straight(data));
}

#[cfg(target_family = "wasm")]
fn platform_decode_straight(
    data: &[u8],
    kind: ImageType,
    done: impl FnOnce(Result<UnassociatedImage, Error>) + 'static,
) {
    crate::image::browser_decoder::BrowserDecoder::decode_straight(Source::Memory(data), kind, Box::new(done));
}

#[cfg(test)]
#[expect(clippy::disallowed_types, reason = "single-threaded test harness")]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    fn decode_now(data: &[u8]) -> DecodeResult {
        let result = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&result);
        decode(data, move |r| *slot.borrow_mut() = Some(r));
        result.take().expect("the default decoder answers before returning")
    }

    #[test]
    fn native_decoder_answers_at_once() {
        assert_eq!(decode_now(b"GIF89a").unwrap_err().message, UNSUPPORTED);
        let png = crate::image::encode_png(&PremultipliedImage::from_vec(Size::new(1, 1), vec![64, 0, 0, 128]));
        let image = decode_now(&png).unwrap();
        assert_eq!(image.data, vec![64, 0, 0, 128]);
    }
}
