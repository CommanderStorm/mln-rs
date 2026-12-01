//! The operations of a test's `metadata.test.operations`: each a JSON
//! array of the operation's name and its arguments, run in order before
//! the test's image or query.

use std::time::Duration;

use mln_style::feature::{PropertyMap, Value};
use mln_style::geo::LatLng;
use serde_json::Value as Json;

use crate::padding::Padding;

/// The camera fields an operation sets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Camera {
    pub center: Option<LatLng>,
    pub center_altitude: Option<f64>,
    pub zoom: Option<f64>,
    pub bearing: Option<f64>,
    pub pitch: Option<f64>,
    pub roll: Option<f64>,
    /// The vertical field of view, in degrees.
    pub fov: Option<f64>,
    pub padding: Option<Padding>,
}

/// The feature whose state an operation sets, reads or removes, or with
/// no id, every feature of the source (layer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureSelector {
    pub source: String,
    pub source_layer: Option<String>,
    pub id: Option<String>,
}

/// A tile level-of-detail setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TileLod {
    MinRadius(f64),
    Scale(f64),
    /// In radians.
    PitchThreshold(f64),
    ZoomShift(f64),
    /// Whether the level of detail depends on the distance from the
    /// camera.
    DistanceMode(bool),
}

/// A style to load: a URL, or a style's JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleSource {
    Url(String),
    Json(String),
}

/// An operation of a test.
#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    /// Waits until the view is loaded, and in a continuous map, with a
    /// duration, first moves the map's clock on by it.
    Wait(Option<Duration>),
    /// Waits until the view is loaded, after which the map may fade (see
    /// [`TestOptions::fade_duration`](crate::options::TestOptions)).
    Idle,
    /// Eases the camera to the fields it sets over the duration.
    EaseTo {
        camera: Camera,
        duration: Duration,
    },
    /// Lets the map run for the duration.
    Sleep(Duration),
    /// `addImage`, `updateImage`: adds or replaces a style image from an
    /// image file of the test's assets.
    AddImage {
        name: String,
        path: String,
        pixel_ratio: f32,
        sdf: bool,
    },
    RemoveImage(String),
    SetStyle(StyleSource),
    /// `setCenter`, `setZoom`, `setBearing`, `setPitch`, `setRoll`,
    /// `setCenterElevation`, `setVerticalFieldOfView`.
    Camera(Camera),
    SetCenterClampedToGround(bool),
    SetFilter {
        layer: String,
        filter: Json,
    },
    SetLayerZoomRange {
        layer: String,
        min: f64,
        max: f64,
    },
    /// `setPaintProperty`, `setLayoutProperty`.
    SetLayerProperty {
        layer: String,
        name: String,
        value: Json,
    },
    SetLight(Json),
    /// Sets the terrain, or with `null` removes it.
    SetTerrain(Json),
    AddLayer {
        layer: Json,
        before: Option<String>,
    },
    RemoveLayer(String),
    AddSource {
        id: String,
        source: Json,
    },
    RemoveSource(String),
    SetGlobalStateProperty {
        name: String,
        value: Json,
    },
    SetFeatureState {
        feature: FeatureSelector,
        state: PropertyMap,
    },
    GetFeatureState(FeatureSelector),
    /// Removes the state's `key`, or all of it.
    RemoveFeatureState {
        feature: FeatureSelector,
        key: Option<String>,
    },
    SetTileLod(TileLod),
}

impl Operation {
    /// Whether the test goes on when the map rejects the value this
    /// operation sets, as GL JS does for a property value that doesn't fit.
    #[must_use]
    pub fn ignores_invalid_value(&self) -> bool {
        matches!(self, Operation::SetLayerProperty { .. } | Operation::SetLayerZoomRange { .. })
    }
}

/// Parses `operations`.
///
/// # Errors
///
/// For an operation the runner doesn't know, or arguments that don't fit
/// it: a test whose operations don't parse can't run.
pub(crate) fn parse_operations(operations: &[Json]) -> Result<Vec<Operation>, String> {
    operations.iter().map(parse_operation).collect()
}

fn parse_operation(operation: &Json) -> Result<Operation, String> {
    let Some([name, args @ ..]) = operation.as_array().map(Vec::as_slice) else {
        return Err(format!("An operation is an array of its name and arguments, not {operation}"));
    };
    let Some(name) = name.as_str() else {
        return Err(format!("An operation's name is a string, not {name}"));
    };
    let args = Args { name, args };
    let camera = |camera: Camera| Ok(Operation::Camera(camera));
    match name {
        "idle" => Ok(Operation::Idle),
        "wait" => Ok(Operation::Wait(args.optional(0).map(|_| args.millis(0)).transpose()?)),
        "sleep" => {
            // GL JS's harness passes the argument to `setTimeout`, which
            // takes a number's string too.
            let duration = match args.optional(0) {
                None => Duration::from_secs(3),
                Some(Json::String(millis)) => {
                    let millis =
                        millis.parse().map_err(|_| format!("sleep's argument 1 is a number, not {millis:?}"))?;
                    duration(name, millis)?
                }
                Some(_) => args.millis(0)?,
            };
            Ok(Operation::Sleep(duration))
        }
        "addImage" | "updateImage" => {
            let options = args.optional(2);
            let option = |key: &str| {
                let options = options?;
                options.get(key)
            };
            Ok(Operation::AddImage {
                name: args.string(0)?,
                path: args.string(1)?,
                pixel_ratio: option("pixelRatio").and_then(Json::as_f64).unwrap_or(1.0) as f32,
                sdf: option("sdf").and_then(Json::as_bool).unwrap_or(false),
            })
        }
        "removeImage" => Ok(Operation::RemoveImage(args.string(0)?)),
        "setStyle" => Ok(Operation::SetStyle(match args.value(0)? {
            Json::String(url) => StyleSource::Url(url.clone()),
            style => StyleSource::Json(style.to_string()),
        })),
        "setCenter" => camera(Camera { center: Some(lat_lng(name, args.value(0)?)?), ..Camera::default() }),
        "setPadding" => camera(Camera { padding: Some(padding(name, args.value(0)?)?), ..Camera::default() }),
        "easeTo" => {
            let Json::Object(options) = args.value(0)? else {
                return Err(format!("easeTo takes an object of options, not {}", args.value(0)?));
            };
            // GL JS's default.
            let mut duration = Duration::from_millis(500);
            let mut camera = Camera::default();
            for (key, value) in options {
                let number = || value.as_f64().ok_or_else(|| format!("easeTo's {key} is a number, not {value}"));
                match key.as_str() {
                    "center" => camera.center = Some(lat_lng(name, value)?),
                    "zoom" => camera.zoom = Some(number()?),
                    "bearing" => camera.bearing = Some(number()?),
                    "pitch" => camera.pitch = Some(number()?),
                    "padding" => camera.padding = Some(padding(name, value)?),
                    "duration" => duration = self::duration(name, number()?)?,
                    _ => return Err(format!("Unsupported easeTo option: {key}")),
                }
            }
            Ok(Operation::EaseTo { camera, duration })
        }
        "setZoom" => camera(Camera { zoom: Some(args.number(0)?), ..Camera::default() }),
        "setBearing" => camera(Camera { bearing: Some(args.number(0)?), ..Camera::default() }),
        "setPitch" => camera(Camera { pitch: Some(args.number(0)?), ..Camera::default() }),
        "setRoll" => camera(Camera { roll: Some(args.number(0)?), ..Camera::default() }),
        "setCenterElevation" => camera(Camera { center_altitude: Some(args.number(0)?), ..Camera::default() }),
        "setVerticalFieldOfView" => camera(Camera { fov: Some(args.number(0)?), ..Camera::default() }),
        "setCenterClampedToGround" => Ok(Operation::SetCenterClampedToGround(args.boolean(0)?)),
        "setFilter" => Ok(Operation::SetFilter { layer: args.string(0)?, filter: args.value(1)?.clone() }),
        "setLayerZoomRange" => {
            Ok(Operation::SetLayerZoomRange { layer: args.string(0)?, min: args.number(1)?, max: args.number(2)? })
        }
        "setPaintProperty" | "setLayoutProperty" => Ok(Operation::SetLayerProperty {
            layer: args.string(0)?,
            name: args.string(1)?,
            value: args.value(2)?.clone(),
        }),
        "setLight" => Ok(Operation::SetLight(args.value(0)?.clone())),
        "setTerrain" => Ok(Operation::SetTerrain(args.optional(0).cloned().unwrap_or(Json::Null))),
        "addLayer" => Ok(Operation::AddLayer {
            layer: args.value(0)?.clone(),
            before: args.optional(1).map(|_| args.string(1)).transpose()?,
        }),
        "removeLayer" => Ok(Operation::RemoveLayer(args.string(0)?)),
        "addSource" => Ok(Operation::AddSource { id: args.string(0)?, source: args.value(1)?.clone() }),
        "removeSource" => Ok(Operation::RemoveSource(args.string(0)?)),
        "setGlobalStateProperty" => {
            Ok(Operation::SetGlobalStateProperty { name: args.string(0)?, value: args.value(1)?.clone() })
        }
        "setFeatureState" => {
            let Json::Object(state) = args.value(1)? else {
                return Err(format!("setFeatureState's state is an object, not {}", args.value(1)?));
            };
            let state = state.iter().map(|(key, value)| (key.clone(), Value::from(value.clone()))).collect();
            Ok(Operation::SetFeatureState { feature: args.feature(0)?, state })
        }
        "getFeatureState" => Ok(Operation::GetFeatureState(args.feature(0)?)),
        "removeFeatureState" => Ok(Operation::RemoveFeatureState {
            feature: args.feature(0)?,
            key: args.optional(1).map(|_| args.string(1)).transpose()?,
        }),
        "setTileLodMinRadius" => Ok(Operation::SetTileLod(TileLod::MinRadius(args.number(0)?))),
        "setTileLodScale" => Ok(Operation::SetTileLod(TileLod::Scale(args.number(0)?))),
        "setTileLodPitchThreshold" => Ok(Operation::SetTileLod(TileLod::PitchThreshold(args.number(0)?))),
        "setTileLodZoomShift" => Ok(Operation::SetTileLod(TileLod::ZoomShift(args.number(0)?))),
        "setTileLodMode" => match args.string(0)?.as_str() {
            "default" => Ok(Operation::SetTileLod(TileLod::DistanceMode(false))),
            "distance" => Ok(Operation::SetTileLod(TileLod::DistanceMode(true))),
            mode => Err(format!("setTileLodMode takes \"default\" or \"distance\", not {mode:?}")),
        },
        _ => Err(format!("Unsupported operation: {name}")),
    }
}

/// The arguments of the operation `name`.
struct Args<'a> {
    name: &'a str,
    args: &'a [Json],
}

/// The `[longitude, latitude]` that `name` takes.
fn lat_lng(name: &str, value: &Json) -> Result<LatLng, String> {
    let coordinate = |i: usize| value.get(i).and_then(Json::as_f64);
    let (Some(lng), Some(lat)) = (coordinate(0), coordinate(1)) else {
        return Err(format!("{name} takes [longitude, latitude], not {value}"));
    };
    LatLng::new(lat, lng).map_err(|e| format!("{name}: {e}"))
}

/// The padding that `name` takes: `top`, `bottom`, `left` and `right`, in
/// pixels.
fn padding(name: &str, value: &Json) -> Result<Padding, String> {
    let side = |side: &str| {
        value.get(side).and_then(Json::as_f64).ok_or_else(|| format!("{name}'s padding has no {side}: {value}"))
    };
    Ok(Padding { top: side("top")?, left: side("left")?, bottom: side("bottom")?, right: side("right")? })
}

/// `millis` milliseconds, which `name` takes.
fn duration(name: &str, millis: f64) -> Result<Duration, String> {
    Duration::try_from_secs_f64(millis / 1000.0)
        .map_err(|_| format!("{name} takes a number of milliseconds, not {millis}"))
}

impl<'a> Args<'a> {
    fn optional(&self, i: usize) -> Option<&'a Json> {
        self.args.get(i)
    }

    fn value(&self, i: usize) -> Result<&'a Json, String> {
        self.args.get(i).ok_or_else(|| format!("{} needs an argument {}", self.name, i + 1))
    }

    fn number(&self, i: usize) -> Result<f64, String> {
        let value = self.value(i)?;
        value.as_f64().ok_or_else(|| format!("{}'s argument {} is a number, not {value}", self.name, i + 1))
    }

    /// A number of milliseconds.
    fn millis(&self, i: usize) -> Result<Duration, String> {
        duration(self.name, self.number(i)?)
    }

    fn string(&self, i: usize) -> Result<String, String> {
        let value = self.value(i)?;
        value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("{}'s argument {} is a string, not {value}", self.name, i + 1))
    }

    fn boolean(&self, i: usize) -> Result<bool, String> {
        let value = self.value(i)?;
        value.as_bool().ok_or_else(|| format!("{}'s argument {} is a boolean, not {value}", self.name, i + 1))
    }

    /// The feature of a feature state operation: `{source, sourceLayer, id}`.
    fn feature(&self, i: usize) -> Result<FeatureSelector, String> {
        let value = self.value(i)?;
        let field = |key: &str| value.get(key).filter(|value| !value.is_null());
        let string = |key: &str| match field(key) {
            None => Ok(None),
            Some(Json::String(s)) => Ok(Some(s.clone())),
            Some(other) => Err(format!("{}'s {key} is a string, not {other}", self.name)),
        };
        let id = match field("id") {
            None => None,
            Some(Json::String(id)) => Some(id.clone()),
            Some(Json::Number(id)) if id.is_u64() => Some(id.to_string()),
            Some(other) => return Err(format!("{}'s id is a string or an unsigned integer, not {other}", self.name)),
        };
        let source = string("source")?.ok_or_else(|| format!("{} needs a source", self.name))?;
        Ok(FeatureSelector { source, source_layer: string("sourceLayer")?, id })
    }
}
