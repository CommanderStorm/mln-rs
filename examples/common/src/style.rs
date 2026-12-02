//! Runtime style edits shared by the desktop and web examples: adding 3D
//! terrain from `examples/styles.json` and overriding the style's projection.

use mln_style::error::Error;

/// The ID of the source that [`add_terrain`] adds.
pub const TERRAIN_SOURCE: &str = "terrain";

/// The ID of the hillshade layer that [`add_terrain`] adds.
const TERRAIN_HILLSHADE: &str = "terrain-hillshade";

/// 3D terrain that the example apps add to a style that has none, from a
/// catalog entry's `terrain`: a `raster-dem` source, the style's `terrain` on
/// it, and optionally a hillshade of it and a sky for a style that has none.
#[derive(Clone, Debug, PartialEq)]
pub struct Terrain {
    /// The `raster-dem` source's JSON.
    pub source: String,
    pub exaggeration: f64,
    pub hillshade: Option<Hillshade>,
    /// The style's `sky` where it has none, as JSON.
    pub sky: Option<String>,
}

/// A hillshade layer of a [`Terrain`]'s source.
#[derive(Clone, Debug, PartialEq)]
pub struct Hillshade {
    /// The layer's paint, as JSON.
    pub paint: String,
    /// The layer that the hillshade goes under, if the style has it, such as
    /// the first that stands on the ground; else it goes on top.
    pub before: Option<String>,
}

impl Terrain {
    /// Parses a catalog entry's `terrain` JSON object.
    pub fn parse(json: &str) -> Result<Terrain, String> {
        // Uses the style parser's borrowed JSON tree so the wasm build doesn't
        // pull in `serde_json::Value`.
        let value: serde_json_borrow::Value<'_> = serde_json::from_str(json).map_err(|e| format!("terrain: {e}"))?;
        let serialize = |value: &serde_json_borrow::Value<'_>| serde_json::to_string(value).unwrap_or_default();
        let source = value.get("source");
        if !source.is_object() {
            return Err("terrain: no source".to_owned());
        }
        let hillshade = value.get("hillshade");
        let hillshade = if hillshade.is_null() {
            None
        } else {
            let paint = hillshade.get("paint");
            let before = hillshade.get("before");
            let before = if before.is_null() {
                None
            } else {
                Some(before.as_str().ok_or("terrain: hillshade.before must be a string")?.to_owned())
            };
            Some(Hillshade { paint: if paint.is_object() { serialize(paint) } else { "{}".to_owned() }, before })
        };
        let sky = value.get("sky");
        Ok(Terrain {
            source: serialize(source),
            exaggeration: value.get("exaggeration").as_f64().ok_or("terrain: no exaggeration")?,
            hillshade,
            sky: sky.is_object().then(|| serialize(sky)),
        })
    }
}

/// Adds `terrain` to the style that `map` loaded, unless it has the source
/// already: the source, the style's `terrain` on it, the hillshade, if any,
/// and the sky, if any and the style has none. Fails while no style is loaded.
pub fn add_terrain(map: &mut mln_engine::map::Map, terrain: &Terrain) -> Result<(), Error> {
    if map.source(TERRAIN_SOURCE).is_some() {
        return Ok(());
    }
    map.add_source_json(TERRAIN_SOURCE, &terrain.source)?;
    map.edit_loaded_style(|style| {
        if let Some(hillshade) = &terrain.hillshade {
            let layer = format!(
                r#"{{"id":"{TERRAIN_HILLSHADE}","type":"hillshade","source":"{TERRAIN_SOURCE}","paint":{}}}"#,
                hillshade.paint
            );
            let before = hillshade.before.as_deref().filter(|id| style.layer(id).is_some());
            style.add_layer_json(&layer, before)?;
        }
        let root = format!(r#"{{"source":"{TERRAIN_SOURCE}","exaggeration":{}}}"#, terrain.exaggeration);
        style.set_root_property_json("terrain", &root)?;
        match &terrain.sky {
            Some(sky) if style.sky().is_none() => style.set_root_property_json("sky", sky),
            _ => Ok(()),
        }
    })
}

/// Sets the style's `projection` to `projection`, or for `None` back to the
/// style document's own. Does nothing while no style is loaded. Fails for a
/// type other than `mercator`, `vertical-perspective`, and `globe`.
pub fn set_projection(map: &mut mln_engine::map::Map, projection: Option<&str>) -> Result<(), Error> {
    if !map.style_document_loaded() {
        return Ok(());
    }
    let json = match projection {
        Some(kind @ ("mercator" | "vertical-perspective" | "globe")) => format!(r#"{{"type":"{kind}"}}"#),
        Some(kind) => return Err(Error::invalid_argument(format!("no projection type {kind:?}"))),
        // Uses the style parser's borrowed JSON tree so the wasm build doesn't
        // pull in `serde_json::Value`.
        None => serde_json::from_str::<serde_json_borrow::Value<'_>>(map.style().json())
            .ok()
            .and_then(|document| serde_json::to_string(document.get("projection")).ok())
            .unwrap_or_else(|| "null".to_owned()),
    };
    map.edit_loaded_style(|style| style.set_root_property_json("projection", &json))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_takes_an_optional_hillshade_and_sky() {
        let source = r#""source":{"type":"raster-dem","url":"https://example.com/dem.json"}"#;
        let bare = Terrain::parse(&format!(r#"{{{source},"exaggeration":1.5}}"#)).unwrap();
        assert_eq!(bare.exaggeration, 1.5);
        assert_eq!(bare.hillshade, None);
        assert_eq!(bare.sky, None);
        let shaded = Terrain::parse(&format!(
            r#"{{{source},"exaggeration":1,"hillshade":{{"paint":{{"hillshade-exaggeration":0.3}},"before":"building"}}}}"#
        ))
        .unwrap();
        let hillshade = shaded.hillshade.unwrap();
        assert_eq!(hillshade.paint, r#"{"hillshade-exaggeration":0.3}"#);
        assert_eq!(hillshade.before.as_deref(), Some("building"));
        assert_eq!(
            Terrain::parse(&format!(r#"{{{source},"exaggeration":1,"hillshade":{{}}}}"#))
                .unwrap()
                .hillshade
                .unwrap()
                .paint,
            "{}"
        );
        let sky =
            Terrain::parse(&format!(r##"{{{source},"exaggeration":1,"sky":{{"fog-color":"#fff"}}}}"##)).unwrap().sky;
        assert_eq!(sky.as_deref(), Some(r##"{"fog-color":"#fff"}"##));
        // An entry without its source or exaggeration, or with a non-string `before`, is rejected.
        assert!(Terrain::parse(r#"{"exaggeration":1}"#).is_err());
        assert!(Terrain::parse(&format!("{{{source}}}")).is_err());
        assert!(Terrain::parse(&format!(r#"{{{source},"exaggeration":1,"hillshade":{{"before":42}}}}"#)).is_err());
    }
}
