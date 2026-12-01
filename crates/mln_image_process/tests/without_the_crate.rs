//! A map whose registry lacks the crate still draws a style written for it.

use std::fmt::Write as _;
use std::sync::Once;

use mln_engine::map::MapMode;
use mln_runtime::{AttachOptions, MapOptions, RenderTarget, Runtime, RuntimeOptions};
use mln_style::bitmap::PremultipliedImage;
use mln_style::size::Size;
use parking_lot::Mutex;

/// The warnings logged so far, each its message followed by ` name=value`
/// for each of its fields.
fn warnings() -> Vec<String> {
    static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    /// An event's message and fields, as one line.
    #[derive(Default)]
    struct Message {
        message: String,
        fields: String,
    }
    impl tracing::field::Visit for Message {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            if field.name() == "message" {
                value.clone_into(&mut self.message);
            } else {
                let _ = write!(self.fields, " {}={value}", field.name());
            }
        }

        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.message = format!("{value:?}");
            } else {
                let _ = write!(self.fields, " {}={value:?}", field.name());
            }
        }
    }
    struct Warnings;
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warnings {
        fn on_event(&self, event: &tracing::Event<'_>, _cx: tracing_subscriber::layer::Context<'_, S>) {
            if *event.metadata().level() <= tracing::Level::WARN {
                let mut message = Message::default();
                event.record(&mut message);
                WARNINGS.lock().push(format!("{}{}", message.message, message.fields));
            }
        }
    }
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        use tracing_subscriber::layer::SubscriberExt;
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(Warnings))
            .expect("the test has no other subscriber");
    });
    WARNINGS.lock().clone()
}

/// The image of `style`, drawn with the built-in types alone.
fn render(style: &str) -> PremultipliedImage {
    let size = Size::new(96, 64);
    let runtime = Runtime::new(&RuntimeOptions::default()).unwrap();
    let options = MapOptions {
        map: mln_engine::map::MapOptions { map_mode: MapMode::Static, size, pixel_ratio: 1.0, ..Default::default() },
        ..Default::default()
    };
    let (map, created) = runtime.create_map(options).unwrap();
    created.wait().unwrap();
    let target = RenderTarget::Offscreen { size, device: Some(render_test::harness_device().unwrap()) };
    let (session, attached) = map.attach(target, AttachOptions::default()).unwrap();
    attached.wait().unwrap();
    map.set_style_json(style).unwrap().wait().unwrap();
    map.request_still_image().unwrap().wait().expect("a still image");
    session.read_texture().unwrap().wait().expect("the still image's pixels")
}

const SHAPES: &str = r#""shapes":{"type":"geojson","data":{"type":"FeatureCollection","features":[
    {"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[-30,-30],[30,-30],[30,30],[-30,30],[-30,-30]]]}},
    {"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[-50,-40],[50,40]]}}]}}"#;

#[test]
fn a_registry_without_the_crate_leaves_out_its_layers_and_draws_routed_layers_on_the_map() {
    warnings();
    let background = r##"{"id":"background","type":"background","paint":{"background-color":"#ffffff"}}"##;
    let fill = r##"{"id":"fill","type":"fill","source":"shapes","filter":["==",["geometry-type"],"Polygon"],
        "paint":{"fill-color":"#3080c0"}}"##;
    let line = r##"{"id":"line","type":"line","source":"shapes","filter":["==",["geometry-type"],"LineString"],
        "paint":{"line-color":"#c03020","line-width":4}}"##;
    let style = |root: &str, layers: &[&str]| {
        format!(r#"{{"version":8,"zoom":0.5,{root}"sources":{{{SHAPES}}},"layers":[{}]}}"#, layers.join(","))
    };

    let routed = fill.replacen('{', r#"{"org.maplibre:destination-target":"t","#, 1);
    let process = r#"{"id":"glow","type":"org.maplibre.image-process","org.maplibre:source-target":"t",
        "org.maplibre:operations":[{"type":"blur","size":4}]}"#;
    let image = render(&style(r#""org.maplibre:targets":[{"id":"t"}],"#, &[background, &routed, process, line]));
    let expected = render(&style("", &[background, fill, line]));
    assert!(image.data != render(&style("", &[background, line])).data, "the routed fill draws");
    assert!(image.data == expected.data, "the image differs from the style's without the crate's layers");

    let warnings = warnings();
    for says in ["org.maplibre.image-process", "org.maplibre:targets", "org.maplibre:destination-target"] {
        assert!(warnings.iter().any(|warning| warning.contains(says)), "no warning of {says} in {warnings:#?}");
    }
}
