use super::{Converter, Convertible, Error};
use crate::sprite::Sprite;

impl Converter for Sprite {
    fn convert(value: &Convertible<'_>, error: &mut Error) -> Option<Sprite> {
        let Some(id_value) = value.object_member("id") else {
            error.message = "id must be defined for sprite object".to_owned();
            return None;
        };
        let Some(id) = id_value.to_string() else {
            error.message = "sprite id must be a string".to_owned();
            return None;
        };

        let Some(url_value) = value.object_member("url") else {
            error.message = "url must be defined for sprite object".to_owned();
            return None;
        };
        let Some(sprite_url) = url_value.to_string() else {
            error.message = "sprite url must be a string".to_owned();
            return None;
        };

        Some(Sprite::new(id, sprite_url))
    }
}
