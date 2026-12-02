// The target of a browser canvas: a WebGL2 context, which is OpenGL ES 3.0,
// on an OffscreenCanvas or an HTMLCanvasElement.
//
// The context belongs to the canvas and is always current, and the browser
// presents the canvas after the task that drew into it, so there is nothing
// to activate or swap.

use mln_gfx::frame::{FrameImage, FrameTarget, Handoff};
use mln_gfx::{Error, Size};
use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, OffscreenCanvas, WebGl2RenderingContext, WebGlContextAttributes};

use crate::frame_image::{FrameImports, default_framebuffer};
use crate::gpu::GlGpu;
use crate::renderer_backend::{PlatformContext, RendererBackend};

/// The canvas's context, which is always current.
struct CanvasContext;

impl PlatformContext for CanvasContext {
    fn make_current(&mut self) {}
    fn done_current(&mut self) {}
}

/// An owned offscreen canvas backing a headless WebGL2 context, which releases
/// its browser WebGL context slot on drop.
pub(crate) struct OffscreenCanvasContext {
    #[expect(dead_code, reason = "keeps the OffscreenCanvas alive for the lifetime of its WebGL2 context")]
    canvas: OffscreenCanvas,
    webgl2: WebGl2RenderingContext,
}

impl PlatformContext for OffscreenCanvasContext {
    fn make_current(&mut self) {}
    fn done_current(&mut self) {}
}

impl Drop for OffscreenCanvasContext {
    fn drop(&mut self) {
        if let Ok(Some(ext)) = self.webgl2.get_extension("WEBGL_lose_context")
            && let Ok(lose) = js_sys::Reflect::get(&ext, &wasm_bindgen::JsValue::from_str("loseContext"))
            && let Ok(func) = lose.dyn_into::<js_sys::Function>()
        {
            let _ = func.call0(&ext);
        }
    }
}

/// Opens a WebGL2 context on `canvas` with premultiplied RGBA and depth/stencil
/// support, and requests `EXT_color_buffer_float`.
pub(crate) fn open_webgl2_context(canvas: &WebCanvas) -> Result<WebGl2RenderingContext, Error> {
    let attributes = WebGlContextAttributes::new();
    attributes.set_alpha(true);
    attributes.set_premultiplied_alpha(true);
    attributes.set_antialias(false);
    attributes.set_depth(true);
    attributes.set_stencil(true);
    let webgl2 = canvas
        .context(&attributes)
        .map_err(|error| Error::failed(format!("{error:?}")))?
        .and_then(|context| context.dyn_into::<WebGl2RenderingContext>().ok())
        .ok_or_else(|| Error::unsupported("the canvas has no WebGL2 context"))?;
    // WebGL2 renders into float textures once this is asked for (the
    // heatmap's half-float one).
    let _ = webgl2.get_extension("EXT_color_buffer_float");
    Ok(webgl2)
}

/// Creates a headless WebGL2 backend backed by a 1x1 `OffscreenCanvas`, for
/// offscreen FBO rendering and pixel readback.
pub(crate) fn offscreen_webgl2_backend() -> Result<RendererBackend, Error> {
    let canvas = OffscreenCanvas::new(1, 1).map_err(|error| Error::failed(format!("{error:?}")))?;
    let webgl2 = open_webgl2_context(&WebCanvas::Offscreen(canvas.clone()))?;
    Ok(RendererBackend::from_parts(webgl2.clone(), Box::new(OffscreenCanvasContext { canvas, webgl2 })))
}

/// A canvas that a [`CanvasTarget`] draws into.
#[derive(Clone, Debug)]
pub enum WebCanvas {
    /// A canvas off the page, such as one that the page transferred to a Web
    /// Worker.
    Offscreen(OffscreenCanvas),
    /// A canvas element of the page.
    Element(HtmlCanvasElement),
}

impl From<OffscreenCanvas> for WebCanvas {
    fn from(canvas: OffscreenCanvas) -> WebCanvas {
        WebCanvas::Offscreen(canvas)
    }
}

impl From<HtmlCanvasElement> for WebCanvas {
    fn from(canvas: HtmlCanvasElement) -> WebCanvas {
        WebCanvas::Element(canvas)
    }
}

impl WebCanvas {
    fn set_size(&self, size: Size) {
        match self {
            WebCanvas::Offscreen(canvas) => {
                canvas.set_width(size.width);
                canvas.set_height(size.height);
            }
            WebCanvas::Element(canvas) => {
                canvas.set_width(size.width);
                canvas.set_height(size.height);
            }
        }
    }

    fn as_js_value(&self) -> &wasm_bindgen::JsValue {
        match self {
            WebCanvas::Offscreen(canvas) => canvas.as_ref(),
            WebCanvas::Element(canvas) => canvas.as_ref(),
        }
    }

    fn context(&self, attributes: &WebGlContextAttributes) -> Result<Option<js_sys::Object>, wasm_bindgen::JsValue> {
        match self {
            WebCanvas::Offscreen(canvas) => canvas.get_context_with_context_options("webgl2", attributes),
            WebCanvas::Element(canvas) => canvas.get_context_with_context_options("webgl2", attributes),
        }
    }
}

/// Frames drawn into a canvas, which the browser presents.
pub struct CanvasTarget {
    canvas: WebCanvas,
    /// The size of the next frame.
    size: Size,
    /// The size of the canvas's drawing buffer.
    canvas_size: Size,
    /// The frame's default framebuffer, imported into the backend's `GlGpu`.
    image: FrameImports,
}

impl CanvasTarget {
    /// A backend on a WebGL2 context of `canvas`, and a target that draws
    /// into the canvas, whose drawing buffer becomes `size` pixels. The
    /// drawing buffer has a depth and a stencil buffer and no antialiasing,
    /// and its colors are premultiplied by their alpha, as the map draws
    /// them.
    ///
    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) when the
    /// browser makes no WebGL2 context, and with
    /// [`ErrorKind::Failed`](mln_gfx::ErrorKind) when it throws.
    pub fn with_backend(canvas: impl Into<WebCanvas>, size: Size) -> Result<(RendererBackend, CanvasTarget), Error> {
        let canvas = canvas.into();
        canvas.set_size(size);
        let webgl2 = open_webgl2_context(&canvas)?;
        let backend = RendererBackend::from_parts(webgl2, Box::new(CanvasContext));
        Ok((backend, CanvasTarget { canvas, size, canvas_size: size, image: FrameImports::default() }))
    }

    /// A backend on the host's wrapped WebGL2 context `device`, and a target
    /// that draws into `canvas`, which must be the context's own canvas.
    ///
    /// Fails with [`ErrorKind::InvalidArgument`](mln_gfx::ErrorKind) when
    /// `canvas` isn't the wrapped context's canvas.
    pub fn with_wrapped(
        device: &crate::web_borrowed::WebGlDevice,
        canvas: impl Into<WebCanvas>,
        size: Size,
    ) -> Result<(RendererBackend, CanvasTarget), Error> {
        let canvas = canvas.into();
        if !device.matches_canvas(canvas.as_js_value()) {
            return Err(Error::invalid_argument(
                "a web canvas target on a wrapped WebGL2 device must use that context's canvas",
            ));
        }
        canvas.set_size(size);
        let backend = RendererBackend::from_web_gl(device);
        Ok((backend, CanvasTarget { canvas, size, canvas_size: size, image: FrameImports::default() }))
    }
}

impl FrameTarget for CanvasTarget {
    type Gpu = GlGpu;

    /// Draws the next frame at `size` pixels. The canvas's drawing buffer
    /// takes the size when that frame begins: resizing it clears it, and the
    /// browser would show it cleared after any task that resized it without
    /// drawing.
    fn resize(&mut self, _gpu: &mut GlGpu, size: Size) {
        self.size = size;
    }

    fn begin_frame(&mut self, gpu: &mut GlGpu) -> Option<FrameImage> {
        let size = self.size;
        if size != std::mem::replace(&mut self.canvas_size, size) {
            self.canvas.set_size(size);
        }
        self.image.get_or_import(|| default_framebuffer(gpu, size))
    }

    /// The browser presents the canvas after the task that drew into it.
    fn end_frame(&mut self, gpu: &mut GlGpu) -> Handoff {
        self.image.release(gpu);
        Handoff::Presented
    }

    fn tear_down(&mut self, gpu: &mut GlGpu) {
        self.image.release(gpu);
    }
}
