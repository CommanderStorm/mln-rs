use mln_gfx::{Error, renderer_backend};

use crate::device::Device;
use crate::gpu::D3d12Gpu;

/// A renderer's backend on a [`Device`]: the [`D3d12Gpu`] that its resources
/// belong to.
pub struct RendererBackend {
    gpu: D3d12Gpu,
}

impl RendererBackend {
    /// A backend on `device`. Backends on one device render independently,
    /// each submitting to the device's queue.
    ///
    /// Fails with [`ErrorKind::Failed`](mln_gfx::ErrorKind) when a D3D12 call
    /// fails.
    pub fn new(device: &Device) -> Result<Self, Error> {
        let gpu = D3d12Gpu::new(device).map_err(|error| Error::failed(error.to_string()))?;
        Ok(RendererBackend { gpu })
    }

    /// The device the backend renders on.
    #[must_use]
    pub fn device(&self) -> &Device {
        self.gpu.device()
    }
}

impl renderer_backend::RendererBackend for RendererBackend {
    type Gpu = D3d12Gpu;
    type Scope<'a> = &'a mut D3d12Gpu;

    fn gpu(&mut self) -> &mut D3d12Gpu {
        &mut self.gpu
    }
}
