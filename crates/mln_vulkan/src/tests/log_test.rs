use mln_builtins::conformance::logs::capture;

#[test]
fn a_device_logs_its_gpu() {
    let (device, records) = capture("mln_vulkan", super::device);
    let Some(device) = device else {
        return;
    };

    let name = device.shared.properties().device_name_as_c_str().unwrap().to_string_lossy().into_owned();
    // The validation layer's warnings aside.
    let records: Vec<_> = records.into_iter().filter(|(level, ..)| *level == tracing::Level::INFO).collect();
    assert_eq!(
        records,
        [(
            tracing::Level::INFO,
            "mln_vulkan::render".to_owned(),
            format!("graphics device uses a Vulkan physical device device={name}")
        )]
    );
}
