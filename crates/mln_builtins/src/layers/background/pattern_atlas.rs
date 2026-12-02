//! The atlas of a background layer's patterns.

use std::sync::Arc;

use etagere::{AllocId, BucketedAtlasAllocator, size2};
use mln_engine::draw::{Resources, Texture};
use mln_engine::image::ImageStore;
use mln_engine::text::atlas::{ImagePosition, RectU16};
use mln_gfx::gpu::TextureFormat;
use mln_gfx::texture2d::SamplerState;
use mln_style::bitmap::PremultipliedImage;
use mln_style::geometry::Point;
use mln_style::hash::HashMap;
use mln_style::image::StyleImage;
use mln_style::size::Size;

/// When copied into the atlas texture, image data is padded by one pixel on
/// each side. Pattern images are padded with a copy of the image data
/// wrapped from the opposite side. This ensures the correct behavior of
/// `GL_LINEAR` texture sampling mode.
const PADDING: u16 = 1;

struct Pattern {
    alloc_id: AllocId,
    position: ImagePosition,
    /// The style's image the pattern was packed from.
    image: Arc<StyleImage>,
}

/// A background layer's pattern images, packed into one texture, each with
/// a padding that wraps it.
pub(crate) struct PatternAtlas {
    allocator: BucketedAtlasAllocator,
    patterns: HashMap<String, Pattern>,
    atlas_image: PremultipliedImage,
    texture: Option<Texture>,
    dirty: bool,
}

/// Clears `pattern` from the atlas's `image` and frees its bin in
/// `allocator`.
fn clear(image: &mut PremultipliedImage, allocator: &mut BucketedAtlasAllocator, pattern: &Pattern) {
    let b = pattern.position.padded_rect;
    let _ = PremultipliedImage::clear(
        image,
        Point::new(u32::from(b.x), u32::from(b.y)),
        Size::new(u32::from(b.w), u32::from(b.h)),
    );
    allocator.deallocate(pattern.alloc_id);
}

impl Default for PatternAtlas {
    fn default() -> Self {
        PatternAtlas::new()
    }
}

impl PatternAtlas {
    #[must_use]
    pub(crate) fn new() -> Self {
        PatternAtlas {
            allocator: BucketedAtlasAllocator::new(size2(64, 64)),
            patterns: HashMap::default(),
            atlas_image: PremultipliedImage::new(Size::new(0, 0)),
            texture: None,
            dirty: true,
        }
    }

    #[must_use]
    pub(crate) fn pattern(&self, id: &str) -> Option<ImagePosition> {
        self.patterns.get(id).map(|pattern| pattern.position.clone())
    }

    /// Packs the image `id` of `images` unless the atlas holds it.
    pub(crate) fn add(&mut self, id: &str, images: &ImageStore) {
        if !self.patterns.contains_key(id)
            && let Some(image) = images.image(id)
        {
            self.add_pattern(image);
        }
    }

    /// Drops the patterns whose images `images` no longer has, or has
    /// replaced since they were packed.
    pub(crate) fn remove_stale(&mut self, images: &ImageStore) {
        let PatternAtlas { allocator, patterns, atlas_image, .. } = self;
        patterns.retain(|id, pattern| {
            let current = images.image(id).is_some_and(|image| Arc::ptr_eq(image, &pattern.image));
            if !current {
                clear(atlas_image, allocator, pattern);
            }
            current
        });
    }

    pub(crate) fn add_pattern(&mut self, image: &Arc<StyleImage>) -> Option<ImagePosition> {
        if self.patterns.contains_key(&image.id) {
            return None;
        }
        let width = u16::try_from(image.image.size.width).ok()?.checked_add(PADDING * 2)?;
        let height = u16::try_from(image.image.size.height).ok()?.checked_add(PADDING * 2)?;

        let (alloc_id, bin) = self.allocate(width, height)?;

        let size = self.pixel_size();
        self.atlas_image.resize(size);

        let src = &image.image;
        let x = u32::from(bin.x) + u32::from(PADDING);
        let y = u32::from(bin.y) + u32::from(PADDING);
        let w = src.size.width;
        let h = src.size.height;

        let atlas = &mut self.atlas_image;
        let _ = PremultipliedImage::copy(src, atlas, Point::new(0, 0), Point::new(x, y), Size::new(w, h));

        // Add 1 pixel wrapped padding on each side of the image.
        let _ = PremultipliedImage::copy(
            src,
            atlas,
            Point::new(0, h.wrapping_sub(1)),
            Point::new(x, y - 1),
            Size::new(w, 1),
        ); // T
        let _ = PremultipliedImage::copy(src, atlas, Point::new(0, 0), Point::new(x, y + h), Size::new(w, 1)); // B
        let _ = PremultipliedImage::copy(
            src,
            atlas,
            Point::new(w.wrapping_sub(1), 0),
            Point::new(x - 1, y),
            Size::new(1, h),
        ); // L
        let _ = PremultipliedImage::copy(src, atlas, Point::new(0, 0), Point::new(x + w, y), Size::new(1, h)); // R

        self.dirty = true;

        let position = ImagePosition::new(bin, image);
        let pattern = Pattern { alloc_id, position: position.clone(), image: Arc::clone(image) };
        self.patterns.insert(image.id.clone(), pattern);
        Some(position)
    }

    #[must_use]
    pub(crate) fn pixel_size(&self) -> Size {
        let size = self.allocator.size();
        Size::new(size.width as u32, size.height as u32)
    }

    /// Allocates a `width` × `height` bin, growing the atlas until it fits:
    /// each step doubles the shorter side (the width when they're equal),
    /// or grows a side the bin is longer than to twice the bin's. The bin is
    /// at the corner of its allocation, which can be larger.
    fn allocate(&mut self, width: u16, height: u16) -> Option<(AllocId, RectU16)> {
        let (w, h) = (i32::from(width), i32::from(height));
        loop {
            if let Some(allocation) = self.allocator.allocate(size2(w, h)) {
                let min = allocation.rectangle.min;
                return Some((allocation.id, RectU16 { x: min.x as u16, y: min.y as u16, w: width, h: height }));
            }
            let size = self.allocator.size();
            let mut grown = size;
            if size.width <= size.height || w > size.width {
                grown.width = w.max(size.width) * 2;
            }
            if size.height < size.width || h > size.height {
                grown.height = h.max(size.height) * 2;
            }
            if grown.width >= i32::from(u16::MAX) || grown.height >= i32::from(u16::MAX) {
                return None;
            }
            self.allocator.grow(grown);
        }
    }

    /// Uploads the atlas image to its texture, which is made again when the
    /// atlas grew since.
    pub(crate) fn upload(&mut self, res: &mut Resources<'_>) {
        let texture = match &self.texture {
            None => {
                let texture = res.texture(TextureFormat::Rgba8Unorm, SamplerState::default());
                &*self.texture.insert(texture)
            }
            Some(texture) if self.dirty => texture,
            Some(_) => return,
        };
        let image = &self.atlas_image;
        let size = mln_gfx::Size::new(image.size.width, image.size.height);
        if let Err(error) = res.write_texture(texture, &image.data, size) {
            res.fail(format!("Uploading the pattern atlas failed: {error}"));
        }
        self.dirty = false;
    }

    /// The atlas's texture, once `upload` made it.
    #[must_use]
    pub(crate) fn texture(&self) -> Option<&Texture> {
        self.texture.as_ref()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn atlas_image(&self) -> &PremultipliedImage {
        &self.atlas_image
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `width` × `height` image of `id`, each pixel's channels its own
    /// number from 1.
    fn image(id: &str, width: u32, height: u32, sdf: bool) -> Arc<StyleImage> {
        let mut image = PremultipliedImage::new(Size::new(width, height));
        for (i, pixel) in image.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = [(i + 1) as u8; 4];
        }
        let image = StyleImage::new(id.to_owned(), image, 1.0, sdf, Vec::new(), Vec::new(), None, None, None);
        Arc::new(image.expect("an image"))
    }

    fn pixel(image: &PremultipliedImage, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * image.size.width + x) * 4) as usize;
        image.data[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn a_pattern_is_packed_with_a_border_wrapped_from_its_opposite_side() {
        let mut atlas = PatternAtlas::new();
        let source = image("pattern", 3, 2, false);
        let position = atlas.add_pattern(&source).expect("packed");
        assert_eq!(atlas.pattern("pattern"), Some(position.clone()));
        let ([left, top], [right, bottom]) = (position.tl(), position.br());
        assert_eq!((right - left, bottom - top), (3, 2));
        assert_eq!((position.display_size(), position.pixel_ratio), ([3.0, 2.0], 1.0));
        assert_eq!(atlas.pixel_size(), atlas.atlas_image().size);

        let (left, top) = (i32::from(left), i32::from(top));
        for y in -1i32..=2 {
            for x in -1i32..=3 {
                if (x == -1 || x == 3) && (y == -1 || y == 2) {
                    continue;
                }
                let expected = pixel(&source.image, x.rem_euclid(3) as u32, y.rem_euclid(2) as u32);
                let packed = pixel(atlas.atlas_image(), (left + x) as u32, (top + y) as u32);
                assert_eq!(packed, expected, "({x}, {y})");
            }
        }
    }

    #[test]
    fn a_pattern_keeps_its_images_sdf_flag() {
        let mut atlas = PatternAtlas::new();
        for (id, sdf) in [("sdf", true), ("rgba", false)] {
            assert_eq!(atlas.add_pattern(&image(id, 8, 8, sdf)).map(|position| position.sdf), Some(sdf));
        }
    }

    #[test]
    fn an_image_is_packed_once_until_the_store_drops_it() {
        let mut atlas = PatternAtlas::new();
        assert!(atlas.add_pattern(&image("one", 16, 12, false)).is_some());
        assert!(atlas.add_pattern(&image("one", 5, 5, false)).is_none(), "already packed");
        assert_eq!(atlas.pattern("one").map(|position| position.display_size()), Some([16.0, 12.0]));

        atlas.remove_stale(&ImageStore::default());
        assert_eq!(atlas.pattern("one"), None);
        assert!(atlas.atlas_image().data.iter().all(|&channel| channel == 0), "the pattern's pixels are cleared");
        assert!(atlas.add_pattern(&image("one", 5, 5, false)).is_some());
        assert_eq!(atlas.pattern("one").map(|position| position.display_size()), Some([5.0, 5.0]));
    }

    #[test]
    fn the_atlas_grows_to_fit_a_pattern_up_to_its_limit() {
        let mut atlas = PatternAtlas::new();
        let wide = atlas.add_pattern(&image("wide", 100, 10, false)).expect("packed");
        assert!(u32::from(wide.br()[0]) < atlas.pixel_size().width);
        assert_eq!(atlas.pixel_size(), atlas.atlas_image().size);
        for width in [40_000, 70_000] {
            assert_eq!(atlas.add_pattern(&image("huge", width, 1, false)), None, "{width}");
        }
        assert_eq!(atlas.pattern("wide"), Some(wide));
    }
}
