//! How the renderer's textures are sampled, and the formats they have.

use crate::gpu::TextureFormat;
use crate::types::{TextureChannelDataType, TextureFilterType, TexturePixelType, TextureWrapType};

pub const MAX_ACTIVE_TEXTURE_UNITS: i32 = 8;

/// How a sampler reads a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SamplerState {
    /// How it filters within a mip level.
    pub filter: TextureFilterType,
    pub wrap_u: TextureWrapType,
    pub wrap_v: TextureWrapType,
    /// The most samples that a `Linear`, `mipmapped` sampler takes along
    /// the longer axis of a pixel's footprint, up to what the device
    /// allows: 1 filters isotropically. Other samplers ignore it.
    pub max_anisotropy: u8,
    /// Whether it blends the two mip levels nearest a pixel's footprint, of
    /// a texture with mips. Without, it reads level 0 only.
    pub mipmapped: bool,
}

impl Default for SamplerState {
    fn default() -> Self {
        SamplerState {
            filter: TextureFilterType::Nearest,
            wrap_u: TextureWrapType::Clamp,
            wrap_v: TextureWrapType::Clamp,
            max_anisotropy: 1,
            mipmapped: false,
        }
    }
}

impl SamplerState {
    /// The anisotropy it filters with, as
    /// [`max_anisotropy`](Self::max_anisotropy) says: at least 1, and 1
    /// unless the sampler is `Linear` and `mipmapped`.
    #[must_use]
    pub fn anisotropy(self) -> u8 {
        if self.filter == TextureFilterType::Linear && self.mipmapped { self.max_anisotropy.max(1) } else { 1 }
    }
}

/// The texture format of `pixel` pixels of `channel` channels that a shader
/// samples.
#[must_use]
pub fn texture_format(pixel: TexturePixelType, channel: TextureChannelDataType) -> TextureFormat {
    match (pixel, channel) {
        (TexturePixelType::Alpha | TexturePixelType::Luminance, TextureChannelDataType::UnsignedByte) => {
            TextureFormat::A8Unorm
        }
        (TexturePixelType::Alpha | TexturePixelType::Luminance, TextureChannelDataType::HalfFloat) => {
            TextureFormat::R16Float
        }
        (TexturePixelType::Alpha | TexturePixelType::Luminance, TextureChannelDataType::Float) => {
            TextureFormat::R32Float
        }
        (TexturePixelType::Depth, _) => TextureFormat::Depth32Float,
        (TexturePixelType::Stencil, _) => TextureFormat::Depth24PlusStencil8,
        (TexturePixelType::Rgba, TextureChannelDataType::UnsignedByte) => TextureFormat::Rgba8Unorm,
        (TexturePixelType::Rgba, TextureChannelDataType::HalfFloat) => TextureFormat::Rgba16Float,
        (TexturePixelType::Rgba, TextureChannelDataType::Float) => TextureFormat::Rgba32Float,
    }
}
