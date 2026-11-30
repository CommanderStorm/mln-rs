use std::sync::Arc;

use super::{Convertible, Error};
use crate::expression::Functions;
use crate::expression::parse::create_expression;
use crate::filter::convert_filter;
use crate::sources::geojson::{ClusterProperties, GeoJSONOptions};

// A number outside an option's integer range saturates (`as`).

/// Converts a GeoJSON source's options, whose `clusterProperties`
/// expressions parse against `functions`.
pub fn convert_geojson_options(
    value: &Convertible<'_>,
    functions: &Arc<Functions>,
    error: &mut Error,
) -> Option<GeoJSONOptions> {
    let mut options = GeoJSONOptions::default();

    if let Some(minzoom_value) = value.object_member("minzoom") {
        if let Some(n) = minzoom_value.to_number() {
            options.minzoom = n as u8;
        } else {
            error.message = "GeoJSON source minzoom value must be a number".to_owned();
            return None;
        }
    }

    if let Some(maxzoom_value) = value.object_member("maxzoom") {
        if let Some(n) = maxzoom_value.to_number() {
            options.maxzoom = n as u8;
        } else {
            error.message = "GeoJSON source maxzoom value must be a number".to_owned();
            return None;
        }
    }

    if let Some(buffer_value) = value.object_member("buffer") {
        if let Some(n) = buffer_value.to_number() {
            options.buffer = n as u16;
        } else {
            error.message = "GeoJSON source buffer value must be a number".to_owned();
            return None;
        }
    }

    if let Some(tolerance_value) = value.object_member("tolerance") {
        if let Some(n) = tolerance_value.to_number() {
            options.tolerance = f64::from(n);
        } else {
            error.message = "GeoJSON source tolerance value must be a number".to_owned();
            return None;
        }
    }

    if let Some(cluster_value) = value.object_member("cluster") {
        if let Some(b) = cluster_value.to_bool() {
            options.cluster = b;
        } else {
            error.message = "GeoJSON source cluster value must be a boolean".to_owned();
            return None;
        }
    }

    if let Some(cluster_max_zoom_value) = value.object_member("clusterMaxZoom") {
        if let Some(n) = cluster_max_zoom_value.to_number() {
            options.cluster_max_zoom = n as u8;
        } else {
            error.message = "GeoJSON source clusterMaxZoom value must be a number".to_owned();
            return None;
        }
    }

    if let Some(cluster_radius_value) = value.object_member("clusterRadius") {
        if let Some(n) = cluster_radius_value.to_number() {
            options.cluster_radius = n as u16;
        } else {
            error.message = "GeoJSON source clusterRadius value must be a number".to_owned();
            return None;
        }
    }

    if let Some(cluster_min_points_value) = value.object_member("clusterMinPoints") {
        if let Some(n) = cluster_min_points_value.to_number() {
            options.cluster_min_points = n as usize;
        } else {
            error.message = "GeoJSON source clusterMinPoints value must be a number".to_owned();
            return None;
        }
    }

    if let Some(line_metrics_value) = value.object_member("lineMetrics") {
        if let Some(b) = line_metrics_value.to_bool() {
            options.line_metrics = b;
        } else {
            error.message = "GeoJSON source lineMetrics value must be a boolean".to_owned();
            return None;
        }
    }

    if let Some(generate_id_value) = value.object_member("generateId") {
        if let Some(b) = generate_id_value.to_bool() {
            options.generate_id = b;
        } else {
            error.message = "GeoJSON source generateId value must be a boolean".to_owned();
            return None;
        }
    }

    if let Some(promote_id_value) = value.object_member("promoteId") {
        let Some(property) = convert_promote_id(&promote_id_value) else {
            error.message =
                "GeoJSON source promoteId value must be a property name, or an object of one source layer's".to_owned();
            return None;
        };
        options.promote_id = Some(property);
    }

    if let Some(filter_value) = value.object_member("filter") {
        let Some(filter) = convert_filter(&filter_value, functions, error) else {
            error.message = format!("GeoJSON source filter value is not a valid filter: {}", error.message);
            return None;
        };
        options.filter = Some(filter);
    }

    if let Some(synchronous_update_value) = value.object_member("synchronousUpdate") {
        if let Some(b) = synchronous_update_value.to_bool() {
            options.synchronous_update = b;
        } else {
            error.message = "GeoJSON source synchronousUpdate value must be a boolean".to_owned();
            return None;
        }
    }

    if let Some(attribution_value) = value.object_member("attribution") {
        let Some(attribution) = attribution_value.to_string() else {
            error.message = "source attribution must be a string".to_owned();
            return None;
        };
        options.attribution = Some(attribution);
    }

    if let Some(cluster_properties) = value.object_member("clusterProperties") {
        if !cluster_properties.is_object() {
            error.message = "GeoJSON source clusterProperties value must be an object".to_owned();
            return None;
        }
        let mut result = ClusterProperties::new();
        debug_assert_eq!(error.message, "");
        cluster_properties.each_member(|k, v| -> Option<Error> {
            // Each property shall be formed as ["key" : [operator,
            // [mapExpression]]] or ["key" : [[operator, ['accumulated'],
            // ['get', key]], [mapExpression]]]
            if !v.is_array() || v.array_length() != 2 {
                error.message = "GeoJSON source clusterProperties member must be an array with length of 2".to_owned();
                return None;
            }
            let Some(map) = create_expression(&v.array_member(1), functions) else {
                error.message = "Failed to convert GeoJSON source clusterProperties map expression".to_owned();
                return None;
            };
            let reduce = if v.array_member(0).is_array() {
                create_expression(&v.array_member(0), functions)
            } else {
                let Some(reduce_op) = v.array_member(0).to_string() else {
                    error.message = "GeoJSON source clusterProperties member must contain a valid operator".to_owned();
                    return None;
                };
                // Reformulate reduce expression to [operator,
                // ['accumulated'], ['get', key]].
                let reduce = serde_json::json!([reduce_op, ["accumulated"], ["get", k]]);
                create_expression(&Convertible::from(&reduce), functions)
            };
            let Some(reduce) = reduce else {
                error.message = "Failed to convert GeoJSON source clusterProperties reduce expression".to_owned();
                return None;
            };
            // `emplace` keeps an existing key.
            result.entry(k.to_owned()).or_insert((Arc::from(map), Arc::from(reduce)));
            None
        });
        if !error.message.is_empty() {
            return None;
        }
        options.cluster_properties = result;
    }

    Some(options)
}

/// A GeoJSON source's `promoteId`: a property name, or an object that names
/// one source layer's property. The source's one layer has no name the style
/// can give, so the object's key isn't read.
fn convert_promote_id(value: &Convertible<'_>) -> Option<String> {
    if !value.is_object() {
        return value.to_string();
    }
    let mut properties = Vec::new();
    value.each_member(|_, property| {
        properties.push(property.to_string());
        None
    });
    match <[_; 1]>::try_from(properties) {
        Ok([property]) => property,
        Err(_) => None,
    }
}

#[cfg(test)]
#[path = "geojson_options_test.rs"]
mod tests;
