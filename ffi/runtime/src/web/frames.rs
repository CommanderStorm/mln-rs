//! Frames as they cross between wasm instances over a `MessagePort`: the
//! map side's requests to its tile workers, and their replies
//! ([`tile_workers`](super::tile_workers) describes the messages).
//!
//! A frame crosses as an array: a `Uint8Array` of its bytes, then its
//! payloads, each a `Uint8Array` or an `ImageBitmap`, all transferred. The
//! receiving instance copies only the frame's bytes into wasm memory and
//! keeps the payloads as they arrived (`mln_wire::host_bytes`,
//! `mln_wire::host_bitmap`). A message of another shape, or one that names
//! a bitmap twice, which would give the bitmap two owners, is rejected
//! whole, and the bitmaps in it are closed.

use mln_engine::worker::worker_codec::Encoded;
use mln_wire::host_bitmap::HostBitmap;
use mln_wire::host_bytes::HostBytes;
use mln_wire::payload::Payload;
use wasm_bindgen::prelude::*;

/// The frames of `message`: an array of frames if `batch`, and otherwise
/// one frame. `None` for a message of another shape, whose bitmaps it
/// closes.
pub(super) fn read(message: &JsValue, batch: bool) -> Option<Vec<Encoded>> {
    let frames: Vec<JsValue> = if batch {
        match message.dyn_ref::<js_sys::Array>() {
            Some(frames) => frames.iter().collect(),
            None => Vec::new(),
        }
    } else {
        vec![message.clone()]
    };
    let bitmaps = js_sys::Array::new();
    let valid = (!batch || js_sys::Array::is_array(message)) && frames.iter().all(|frame| check(frame, &bitmaps));
    if !valid {
        close_bitmaps(message);
        return None;
    }
    Some(frames.into_iter().filter_map(|frame| frame.dyn_into().ok().map(|frame| decode(&frame))).collect())
}

/// Whether `frame` is an array of a `Uint8Array` and then payloads, none of
/// them a bitmap of `bitmaps`, the bitmaps of the message's frames before,
/// to which it adds its own.
fn check(frame: &JsValue, bitmaps: &js_sys::Array) -> bool {
    let Some(parts) = frame.dyn_ref::<js_sys::Array>() else {
        return false;
    };
    let mut parts = parts.iter();
    if !parts.next().is_some_and(|bytes| bytes.is_instance_of::<js_sys::Uint8Array>()) {
        return false;
    }
    parts.all(|part| {
        if !part.is_instance_of::<web_sys::ImageBitmap>() {
            return part.is_instance_of::<js_sys::Uint8Array>();
        }
        let first = !bitmaps.includes(&part, 0);
        bitmaps.push(&part);
        first
    })
}

/// A frame that `check` passed: its bytes copied into wasm memory, its
/// payloads the arrays and bitmaps that arrived.
fn decode(frame: &js_sys::Array) -> Encoded {
    let mut parts = frame.iter();
    let bytes = parts
        .next()
        .and_then(|bytes| bytes.dyn_into::<js_sys::Uint8Array>().ok())
        .map(|bytes| bytes.to_vec())
        .unwrap_or_default();
    let payloads = parts
        .filter_map(|part| match part.dyn_into::<web_sys::ImageBitmap>() {
            Ok(bitmap) => Some(Payload::Bitmap(HostBitmap::new(bitmap))),
            Err(part) => part.dyn_into::<js_sys::Uint8Array>().ok().map(|array| Payload::Host(HostBytes::new(array))),
        })
        .collect();
    Encoded { bytes, payloads }
}

/// Closes each bitmap in `message`, a rejected message, once.
fn close_bitmaps(message: &JsValue) {
    fn collect(value: &JsValue, depth: u8, bitmaps: &js_sys::Array) {
        if value.is_instance_of::<web_sys::ImageBitmap>() {
            if !bitmaps.includes(value, 0) {
                bitmaps.push(value);
            }
        } else if let Some(items) = value.dyn_ref::<js_sys::Array>()
            && depth > 0
        {
            for item in items.iter() {
                collect(&item, depth - 1, bitmaps);
            }
        }
    }
    let bitmaps = js_sys::Array::new();
    // A batch, its frames, their parts.
    collect(message, 2, &bitmaps);
    for bitmap in bitmaps.iter() {
        bitmap.unchecked_into::<web_sys::ImageBitmap>().close();
    }
}

/// `frame` as an array to post, whose buffers and bitmaps it adds to
/// `transfer`: the payloads leave this instance rather than being copied,
/// and those still in wasm memory are copied out once.
pub(super) fn write(frame: Encoded, transfer: &js_sys::Array) -> js_sys::Array {
    let array = |part: js_sys::Uint8Array| {
        let buffer = part.buffer();
        if !transfer.includes(&buffer, 0) {
            transfer.push(&buffer);
        }
        JsValue::from(part)
    };
    let payload = |payload: Payload| match payload {
        Payload::Bytes(bytes) => array(js_sys::Uint8Array::from(&bytes[..])),
        Payload::Shared(bytes) => array(js_sys::Uint8Array::from(&bytes[..])),
        Payload::Host(bytes) => array(bytes.into_array().unwrap_or_default()),
        // One that is gone fails to read on the other side.
        Payload::Bitmap(bitmap) => match bitmap.take() {
            Some(bitmap) => {
                transfer.push(&bitmap);
                bitmap.into()
            }
            None => array(js_sys::Uint8Array::default()),
        },
    };
    std::iter::once(array(js_sys::Uint8Array::from(&frame.bytes[..])))
        .chain(frame.payloads.into_iter().map(payload))
        .collect()
}

/// Posts `message` to `port`, transferring `transfer`. If it can't, it
/// closes the bitmaps it would have transferred, which their owners took
/// out to transfer (`HostBitmap::take`).
pub(super) fn post(port: &web_sys::MessagePort, message: &JsValue, transfer: &js_sys::Array) -> Result<(), JsValue> {
    let posted = port.post_message_with_transferable(message, transfer);
    if posted.is_err() {
        for item in transfer.iter() {
            if let Some(bitmap) = item.dyn_ref::<web_sys::ImageBitmap>() {
                bitmap.close();
            }
        }
    }
    posted
}

/// A reply whose header can't be read, which the map side takes as the
/// instance lost.
pub(super) fn lost() -> js_sys::Array {
    js_sys::Array::of1(&js_sys::Uint8Array::default())
}
