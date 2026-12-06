//! Browser (`wasm32-unknown-unknown`) network reachability via `navigator.onLine`
//! and `online`/`offline` events on `globalThis` (`Window` or `WorkerGlobalScope`).

#![expect(unsafe_code, reason = "wasm32-unknown-unknown has no threads, so JS handles are Send + Sync")]

use std::sync::Arc;

use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::JsValue;

use crate::storage::network_monitor::{MonitorCallback, PlatformMonitor};
use crate::storage::network_status::Status;

struct WebMonitor {
    target: web_sys::EventTarget,
    online: Closure<dyn Fn()>,
    offline: Closure<dyn Fn()>,
}

// SAFETY: the browser build (`wasm32-unknown-unknown` without atomics) runs on
// a single thread, so `target` and the closures are only ever touched on it.
unsafe impl Send for WebMonitor {}
// SAFETY: as for `Send`.
unsafe impl Sync for WebMonitor {}

impl PlatformMonitor for WebMonitor {}

impl Drop for WebMonitor {
    fn drop(&mut self) {
        let _ = self.target.remove_event_listener_with_callback("online", self.online.as_ref().unchecked_ref());
        let _ = self.target.remove_event_listener_with_callback("offline", self.offline.as_ref().unchecked_ref());
    }
}

pub(super) fn start(callback: MonitorCallback) -> Option<Box<dyn PlatformMonitor>> {
    let global = js_sys::global();
    let target: web_sys::EventTarget = global.clone().dyn_into().ok()?;

    let initial_online = is_navigator_online(&global);
    callback(if initial_online { Status::Online } else { Status::Offline }, false);

    let on_online_cb = Arc::clone(&callback);
    let online = Closure::<dyn Fn()>::new(move || {
        on_online_cb(Status::Online, true);
    });
    let on_offline_cb = callback;
    let offline = Closure::<dyn Fn()>::new(move || {
        on_offline_cb(Status::Offline, true);
    });

    if target.add_event_listener_with_callback("online", online.as_ref().unchecked_ref()).is_err() {
        return None;
    }
    if target.add_event_listener_with_callback("offline", offline.as_ref().unchecked_ref()).is_err() {
        let _ = target.remove_event_listener_with_callback("online", online.as_ref().unchecked_ref());
        return None;
    }

    Some(Box::new(WebMonitor { target, online, offline }))
}

fn is_navigator_online(global: &JsValue) -> bool {
    let Ok(navigator) = js_sys::Reflect::get(global, &JsValue::from_str("navigator")) else {
        return true;
    };
    if navigator.is_undefined() || navigator.is_null() {
        return true;
    }
    let Ok(on_line) = js_sys::Reflect::get(&navigator, &JsValue::from_str("onLine")) else {
        return true;
    };
    on_line.as_bool().unwrap_or(true)
}
