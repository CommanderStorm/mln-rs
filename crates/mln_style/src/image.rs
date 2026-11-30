//! A style's images: an icon or pattern with its pixels, pixel ratio,
//! stretch areas and content box, from a sprite or added by the app.

use crate::bitmap::PremultipliedImage;
use crate::error::Error;
use crate::size::Size;

pub type ImageStretch = (f32, f32);
pub type ImageStretches = Vec<ImageStretch>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, mln_wire::Wire)]
pub enum TextFit {
    StretchOrShrink,
    StretchOnly,
    Proportional,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct ImageContent {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// An image in a style, by the ID that layers name it with.
#[derive(Clone, Debug, mln_wire::Wire)]
pub struct StyleImage {
    pub id: String,
    pub image: PremultipliedImage,
    /// Pixel ratio of the sprite image.
    pub pixel_ratio: f32,
    /// Whether this image should be interpreted as a signed distance field
    /// icon.
    pub sdf: bool,
    /// Stretch areas of this image.
    pub stretch_x: ImageStretches,
    pub stretch_y: ImageStretches,
    /// The space where text can be fit into this image.
    pub content: Option<ImageContent>,
    /// If `icon-text-fit` is used in a layer with this image, this option
    /// defines constraints on the horizontal scaling of the image.
    pub text_fit_width: Option<TextFit>,
    /// If `icon-text-fit` is used in a layer with this image, this option
    /// defines constraints on the vertical scaling of the image.
    pub text_fit_height: Option<TextFit>,
    /// Whether the image stays in its style once no layer uses it, whatever
    /// the map's policy for unused images says.
    pub keep_unused: bool,
}

fn validate_stretch(stretches: &ImageStretches, size: f32) -> bool {
    if stretches.is_empty() {
        return true;
    }
    let mut last = 0.0f32;
    for part in stretches {
        if part.0 < last || part.1 < part.0 || size < part.1 {
            return false;
        }
        last = part.1;
    }
    true
}

fn validate_content(content: &ImageContent, size: Size) -> bool {
    let (width, height) = (size.width as f32, size.height as f32);
    if content.left < 0.0 || width < content.left {
        return false;
    }
    if content.top < 0.0 || height < content.top {
        return false;
    }
    if content.right < 0.0 || width < content.right {
        return false;
    }
    if content.bottom < 0.0 || height < content.bottom {
        return false;
    }
    if content.right < content.left {
        return false;
    }
    if content.bottom < content.top {
        return false;
    }
    true
}

impl StyleImage {
    /// Creates an image. Fails with
    /// [`ErrorKind::InvalidArgument`](crate::error::ErrorKind) for an empty image,
    /// a pixel ratio that isn't positive, or stretches or a content area
    /// outside the image.
    #[expect(clippy::too_many_arguments, reason = "each argument is a field of the image")]
    pub fn new(
        id: String,
        image: PremultipliedImage,
        pixel_ratio: f32,
        sdf: bool,
        stretch_x: ImageStretches,
        stretch_y: ImageStretches,
        content: Option<ImageContent>,
        text_fit_width: Option<TextFit>,
        text_fit_height: Option<TextFit>,
    ) -> Result<Self, Error> {
        if !image.valid() {
            return Err(Error::invalid_argument("dimensions may not be zero"));
        } else if pixel_ratio <= 0.0 {
            return Err(Error::invalid_argument("pixelRatio may not be <= 0"));
        } else if !validate_stretch(&stretch_x, image.size.width as f32) {
            return Err(Error::invalid_argument("stretchX is out of bounds or overlapping"));
        } else if !validate_stretch(&stretch_y, image.size.height as f32) {
            return Err(Error::invalid_argument("stretchY is out of bounds or overlapping"));
        } else if content.as_ref().is_some_and(|content| !validate_content(content, image.size)) {
            return Err(Error::invalid_argument("content area is invalid"));
        }
        Ok(StyleImage {
            id,
            image,
            pixel_ratio,
            sdf,
            stretch_x,
            stretch_y,
            content,
            text_fit_width,
            text_fit_height,
            keep_unused: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An image of `width` by `height` pixels, with no `sdf` or text fit.
    fn image(
        (width, height): (u32, u32),
        pixel_ratio: f32,
        stretch_x: ImageStretches,
        stretch_y: ImageStretches,
        content: Option<ImageContent>,
    ) -> Result<StyleImage, String> {
        let pixels = PremultipliedImage::new(Size::new(width, height));
        StyleImage::new("test".to_owned(), pixels, pixel_ratio, false, stretch_x, stretch_y, content, None, None)
            .map_err(|error| error.message)
    }

    fn content(left: f32, top: f32, right: f32, bottom: f32) -> ImageContent {
        ImageContent { left, top, right, bottom }
    }

    #[test]
    fn an_invalid_image_is_refused_with_a_reason() {
        let stretch_x = "stretchX is out of bounds or overlapping";
        let stretch_y = "stretchY is out of bounds or overlapping";
        for (name, result, error) in [
            ("no width", image((0, 16), 2.0, vec![], vec![], None), "dimensions may not be zero"),
            ("no height", image((16, 0), 2.0, vec![], vec![], None), "dimensions may not be zero"),
            ("no pixel ratio", image((16, 16), 0.0, vec![], vec![], None), "pixelRatio may not be <= 0"),
            ("a stretch before the left", image((16, 16), 1.0, vec![(-1.0, 3.0)], vec![], None), stretch_x),
            ("overlapping stretches", image((16, 16), 1.0, vec![(0.0, 3.0), (2.0, 4.0)], vec![], None), stretch_x),
            ("a stretch past the bottom", image((16, 16), 1.0, vec![], vec![(14.0, 20.0)], None), stretch_y),
            ("unsorted stretches", image((16, 16), 1.0, vec![], vec![(4.0, 8.0), (2.0, 3.0)], None), stretch_y),
            (
                "content past the corner",
                image((16, 16), 1.0, vec![], vec![], Some(content(0.0, 0.0, 24.0, 28.0))),
                "content area is invalid",
            ),
            (
                "inverted content",
                image((16, 16), 1.0, vec![], vec![], Some(content(14.0, 14.0, 12.0, 10.0))),
                "content area is invalid",
            ),
            (
                "content before the corner",
                image((16, 16), 1.0, vec![], vec![], Some(content(-2.0, -8.0, 12.0, 10.0))),
                "content area is invalid",
            ),
        ] {
            assert_eq!(Some(error.to_owned()), result.err(), "{name}");
        }
    }

    #[test]
    fn a_valid_image_keeps_its_stretches_and_content() {
        let image =
            image((20, 12), 1.5, vec![(2.0, 14.0)], vec![(0.0, 4.0), (8.0, 12.0)], Some(content(2.0, 2.0, 14.0, 10.0)))
                .unwrap();
        assert_eq!((Size::new(20, 12), 1.5), (image.image.size, image.pixel_ratio));
        assert_eq!(vec![(2.0, 14.0)], image.stretch_x);
        assert_eq!(vec![(0.0, 4.0), (8.0, 12.0)], image.stretch_y);
        assert_eq!(Some(content(2.0, 2.0, 14.0, 10.0)), image.content);
    }
}
