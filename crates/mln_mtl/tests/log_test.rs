#![cfg(target_vendor = "apple")]

// A library device logs the GPU it is on.

use mln_builtins::conformance::logs::capture;
use mln_mtl::Device;

#[test]
fn a_device_logs_its_gpu() {
    let (device, records) = capture("mln_mtl", || Device::new(None).expect("Metal device"));

    let message = format!("graphics device uses a Metal device device={}", device.name());
    assert_eq!(records, [(tracing::Level::INFO, "mln_mtl::render".to_owned(), message)]);
}
