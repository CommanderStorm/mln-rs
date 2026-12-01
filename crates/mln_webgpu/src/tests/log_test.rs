use mln_builtins::conformance::logs::capture;

use crate::device::backend_type_to_string;

#[test]
fn a_device_logs_its_adapter() {
    let (device, records) = capture("mln_webgpu", super::device);
    let Some(device) = device else {
        return;
    };

    let info = device.adapter_info();
    let message = format!(
        "Graphics device uses a WebGPU adapter adapter={} backend={}",
        info.name,
        backend_type_to_string(info.backend)
    );
    assert_eq!(records, [(tracing::Level::INFO, "mln_webgpu::render".to_owned(), message)]);
}
