use std::rc::Rc;

use mln_gfx::gpu::Gpu as _;
use mln_gfx::texture2d::SamplerState;
use mln_style::bitmap::PremultipliedImage;
use mln_style::size::Size;

use super::fake_gpu::FakeGpu;
use crate::draw::context::Context;
use crate::draw::resources::Resources;

// An image texture with mips makes them from each image it uploads, after
// the write; one without has none to make.
#[test]
fn an_image_texture_with_mips_makes_them_from_each_upload() {
    let mut gpu = FakeGpu::default();
    let mut context = Context::new(*gpu.caps(), 1.0);
    let image = || Rc::new(PremultipliedImage::new(Size::new(4, 2)));
    let mut res = Resources::new(&mut gpu, &mut context);
    let mipmapped = res.mipmapped_image_texture(image(), SamplerState::default());
    let plain = res.image_texture(image(), SamplerState::default());

    let generations = |gpu: &mut FakeGpu, context: &mut Context, texture| {
        context.upload_texture(gpu, texture).expect("the upload");
        let id = context.gpu_texture(texture).expect("the texture's").id();
        gpu.mip_generations(id)
    };
    assert_eq!(generations(&mut gpu, &mut context, &mipmapped), Some(1));
    assert_eq!(generations(&mut gpu, &mut context, &plain), None);
    assert_eq!(generations(&mut gpu, &mut context, &mipmapped), Some(1), "no image, no upload");

    Resources::new(&mut gpu, &mut context).set_image(&mipmapped, image());
    assert_eq!(generations(&mut gpu, &mut context, &mipmapped), Some(2), "a new image's");

    drop((mipmapped, plain));
    context.tear_down(&mut gpu);
    assert_eq!(gpu.live(), 0);
}
