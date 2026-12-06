//! The renderer's textures. Each is a [`Texture2D`] in the context's store,
//! which its owner and the draws that bind it hold as a
//! [`Texture`](crate::draw::store::Texture).

use std::rc::Rc;

use mln_gfx::Size;
use mln_gfx::gpu::{Gpu, GpuError, SamplerId, TextureDesc, TextureFormat, TextureId, TextureRegion, TextureUsage};
use mln_gfx::rendering_stats::RenderingStats;
use mln_gfx::texture2d::SamplerState;
use mln_style::bitmap::PremultipliedImage;

use crate::draw::resources::{Device, SharedGpuTexture};
use crate::tile_store::raster::RasterImage;

/// The image a texture's next upload writes.
pub(crate) enum TextureImage {
    Owned(Rc<PremultipliedImage>),
    /// A raster image, which the texture shares with its tile.
    Raster(RasterImage),
}

impl TextureImage {
    fn size(&self) -> mln_style::size::Size {
        match self {
            TextureImage::Owned(image) => image.size,
            TextureImage::Raster(image) => image.size(),
        }
    }
}

/// A texture of the renderer: its size, format and sampler state, the image
/// it waits to upload, and once made, a texture of the backend's
/// [`Gpu`](mln_gfx::gpu::Gpu), which the texture lets go of when it
/// replaces it or drops, and which bindings made of it hold until they go. The context changes it, and lends it to set up as a
/// `TextureMut`.
pub(crate) struct Texture2D {
    texture: Option<SharedGpuTexture>,
    size: Size,
    format: TextureFormat,
    render_target: bool,
    /// Whether it is made with a full chain of mip levels.
    mipmapped: bool,
    sampler: SamplerState,
    /// The context's sampler of `sampler`, once a draw bound it.
    sampler_id: Option<SamplerId>,
    /// The image the next upload writes.
    image: Option<TextureImage>,
}

impl Texture2D {
    /// An RGBA texture without a size.
    pub(crate) fn new() -> Texture2D {
        Texture2D {
            texture: None,
            size: Size::new(0, 0),
            format: TextureFormat::Rgba8Unorm,
            render_target: false,
            mipmapped: false,
            sampler: SamplerState::default(),
            sampler_id: None,
            image: None,
        }
    }

    /// The texture's size, in texels.
    #[must_use]
    pub(crate) fn size(&self) -> Size {
        self.size
    }

    /// Sets the size the texture is made with. A texture made with another
    /// size goes.
    fn set_size(&mut self, size: Size) {
        if size != self.size {
            self.release();
            self.size = size;
        }
    }

    #[must_use]
    pub(crate) fn format(&self) -> TextureFormat {
        self.format
    }

    /// Sets the format the texture is made with. A texture made with
    /// another format goes.
    fn set_format(&mut self, format: TextureFormat) {
        if format != self.format {
            self.release();
            self.format = format;
        }
    }

    /// How shaders sample the texture.
    #[must_use]
    pub(crate) fn sampler(&self) -> SamplerState {
        self.sampler
    }

    /// The context's sampler of the texture's sampler state, once a draw
    /// bound it.
    pub(crate) fn sampler_id(&self) -> Option<SamplerId> {
        self.sampler_id
    }

    pub(crate) fn set_sampler_id(&mut self, sampler: SamplerId) {
        self.sampler_id = Some(sampler);
    }

    /// Whether the texture has an image to upload.
    pub(crate) fn has_image(&self) -> bool {
        self.image.is_some()
    }

    /// The backend's texture, once made, which bindings made of it hold.
    pub(crate) fn gpu_texture(&self) -> Option<&SharedGpuTexture> {
        self.texture.as_ref()
    }

    /// Makes the backend's texture of the size and format set through `gpu`
    /// and `device`, unless it is made. Fails for an empty size.
    pub(crate) fn create(&mut self, gpu: &mut dyn Gpu, device: &mut Device) -> Result<TextureId, GpuError> {
        if let Some(texture) = &self.texture {
            return Ok(texture.id());
        }
        let desc = TextureDesc {
            label: if self.render_target { "render target" } else { "texture" },
            size: self.size,
            format: self.format,
            usage: TextureUsage { sampled: true, render_target: self.render_target, copy_src: self.render_target },
            mipmapped: self.mipmapped,
        };
        let texture = device.texture(gpu, &desc, Some(self.bytes()))?;
        let id = texture.id();
        self.texture = Some(Rc::new(texture));
        Ok(id)
    }

    /// Writes `data`, the texels of a texture of `size` in rows from the top,
    /// to the whole texture, first making it of that size, and then its mips
    /// from them if it has any. Empty `data` leaves the texels unspecified,
    /// and an empty size makes no texture. Fails while a pass is open for a
    /// texture with mips, as making them does.
    pub(crate) fn upload_data(
        &mut self,
        gpu: &mut dyn Gpu,
        device: &mut Device,
        data: &[u8],
        size: Size,
    ) -> Result<(), GpuError> {
        self.set_size(size);
        if size.is_empty() {
            return Ok(());
        }
        let texture = self.create(gpu, device)?;
        if data.is_empty() {
            return Ok(());
        }
        write(gpu, &mut device.stats, texture, data, TextureRegion { x: 0, y: 0, size })?;
        if self.mipmapped { gpu.generate_mipmaps(texture) } else { Ok(()) }
    }

    /// Writes `data`, the texels of a region of `size` in rows from the top,
    /// at `x`, `y` of the texture, first making it.
    pub(crate) fn upload_sub_region(
        &mut self,
        gpu: &mut dyn Gpu,
        device: &mut Device,
        data: &[u8],
        size: Size,
        x: u32,
        y: u32,
    ) -> Result<(), GpuError> {
        if size.is_empty() {
            return Ok(());
        }
        let texture = self.create(gpu, device)?;
        let region = TextureRegion { x, y, size };
        write(gpu, &mut device.stats, texture, data, region)
    }

    /// Writes the image [`TextureMut::set_image`] set, if any.
    pub(crate) fn upload(&mut self, gpu: &mut dyn Gpu, device: &mut Device) -> Result<(), GpuError> {
        match self.image.take() {
            None => Ok(()),
            Some(TextureImage::Owned(image)) => self.upload_pixels(gpu, device, &image),
            Some(TextureImage::Raster(RasterImage::Pixels(image))) => self.upload_pixels(gpu, device, &image),
            #[cfg(target_family = "wasm")]
            Some(TextureImage::Raster(RasterImage::Bitmap(bitmap))) => self.upload_bitmap(gpu, device, &bitmap),
        }
    }

    /// Writes `image` to the whole texture as `upload_data` does, unless it
    /// has no pixels.
    fn upload_pixels(
        &mut self,
        gpu: &mut dyn Gpu,
        device: &mut Device,
        image: &PremultipliedImage,
    ) -> Result<(), GpuError> {
        if image.valid() { self.upload_data(gpu, device, &image.data, texture_size(image.size)) } else { Ok(()) }
    }

    /// Writes `bitmap` to the whole texture, first making it of its size,
    /// and then its mips from it if it has any. Fails for a bitmap that was
    /// transferred away.
    #[cfg(target_family = "wasm")]
    fn upload_bitmap(
        &mut self,
        gpu: &mut dyn Gpu,
        device: &mut Device,
        bitmap: &mln_wire::host_bitmap::HostBitmap,
    ) -> Result<(), GpuError> {
        let size = Size::new(bitmap.width(), bitmap.height());
        self.set_size(size);
        if size.is_empty() {
            return Ok(());
        }
        let texture = self.create(gpu, device)?;
        let image = bitmap.bitmap().ok_or_else(|| GpuError::Invalid("an image bitmap that is gone".to_owned()))?;
        gpu.write_texture_from_bitmap(texture, 0, 0, &image)?;
        device.stats.num_texture_updates += 1;
        device.stats.texture_update_bytes += size.width as usize * size.height as usize * 4;
        if self.mipmapped { gpu.generate_mipmaps(texture) } else { Ok(()) }
    }

    /// The texture a draw binds, made through `gpu` and holding its image.
    pub(crate) fn bind(&mut self, gpu: &mut dyn Gpu, device: &mut Device) -> Result<TextureId, GpuError> {
        self.upload(gpu, device)?;
        self.create(gpu, device)
    }

    /// The bytes the texture takes, its mip levels' included.
    pub(crate) fn bytes(&self) -> usize {
        let texel = self.format.bytes_per_texel().unwrap_or(4) as usize;
        let bytes = self.size.width as usize * self.size.height as usize * texel;
        // The levels below the first add up to a third of it.
        if self.mipmapped { bytes + bytes / 3 } else { bytes }
    }

    /// Lets go of the backend's texture, which goes once the bindings made
    /// of it do.
    fn release(&mut self) {
        self.texture = None;
    }
}

/// A texture of the context's store, to set up: changes that replace its
/// backend's texture let go of that.
pub(crate) struct TextureMut<'a> {
    texture: &'a mut Texture2D,
}

impl<'a> TextureMut<'a> {
    pub(crate) fn new(texture: &'a mut Texture2D) -> TextureMut<'a> {
        TextureMut { texture }
    }

    /// Sets the size the texture is made with. A texture made with another
    /// size goes.
    pub(crate) fn set_size(&mut self, size: Size) {
        self.texture.set_size(size);
    }

    /// Sets the format the texture is made with. A texture made with
    /// another format goes.
    pub(crate) fn set_format(&mut self, format: TextureFormat) {
        self.texture.set_format(format);
    }

    /// Makes the texture one that passes draw into, as well as one that
    /// shaders sample.
    pub(crate) fn set_render_target(&mut self) {
        self.texture.render_target = true;
    }

    /// Makes the texture with a full chain of mip levels, or with one. A
    /// texture made otherwise goes.
    pub(crate) fn set_mipmapped(&mut self, mipmapped: bool) {
        if mipmapped != self.texture.mipmapped {
            self.texture.release();
            self.texture.mipmapped = mipmapped;
        }
    }

    /// Sets how shaders sample the texture, with an anisotropy of at least 1.
    pub(crate) fn set_sampler(&mut self, sampler: SamplerState) {
        let texture = &mut *self.texture;
        let sampler = SamplerState { max_anisotropy: sampler.max_anisotropy.max(1), ..sampler };
        if sampler != texture.sampler {
            texture.sampler = sampler;
            texture.sampler_id = None;
        }
    }

    /// Sets the RGBA image the next upload writes, and the texture's size to
    /// the image's.
    pub(crate) fn set_image(&mut self, image: Option<impl Into<TextureImage>>) {
        let image = image.map(Into::into);
        if let Some(image) = &image {
            self.set_size(texture_size(image.size()));
            self.set_format(TextureFormat::Rgba8Unorm);
        }
        self.texture.image = image;
    }
}

impl From<Rc<PremultipliedImage>> for TextureImage {
    fn from(image: Rc<PremultipliedImage>) -> Self {
        TextureImage::Owned(image)
    }
}

impl From<RasterImage> for TextureImage {
    fn from(image: RasterImage) -> Self {
        TextureImage::Raster(image)
    }
}

/// Writes `data` to `region` of `texture` through `gpu`, and counts the
/// write in `stats`.
fn write(
    gpu: &mut dyn Gpu,
    stats: &mut RenderingStats,
    texture: TextureId,
    data: &[u8],
    region: TextureRegion,
) -> Result<(), GpuError> {
    gpu.write_texture(texture, region, data)?;
    stats.num_texture_updates += 1;
    stats.texture_update_bytes += data.len();
    Ok(())
}

/// The size of a texture of an image of `size`.
#[must_use]
pub(crate) fn texture_size(size: mln_style::size::Size) -> Size {
    Size::new(size.width, size.height)
}
