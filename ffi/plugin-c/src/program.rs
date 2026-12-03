//! C ABI `ProgramHandle` implementation over `plugin_layer.h`.

use core::any::Any;
use std::sync::Arc;

use mln_plugin::backend::ProgramHandle;
use mln_plugin::{Program, ProgramDesc, Result};

use crate::convert::{
    attribute_format_to_raw, block_member_type_to_raw, buffer_kind_to_raw, check_diagnostic, check_status,
    glsl_precision_to_raw, new_diagnostic, projection_mode_to_raw, shader_stages_to_raw, texture_read_to_raw,
    variants_to_raw,
};
use crate::sys;

#[derive(Debug)]
pub(crate) struct CProgram {
    raw: sys::mln_plugin_program,
}

// `mln_plugin_program` is an immutable handle in the host's synchronized handle table.
unsafe impl Send for CProgram {}
unsafe impl Sync for CProgram {}

impl CProgram {
    pub(crate) const fn raw(&self) -> sys::mln_plugin_program {
        self.raw
    }
}

impl Drop for CProgram {
    fn drop(&mut self) {
        if self.raw != sys::MLN_HANDLE_NULL {
            // SAFETY: Exclusively owned handle returned by `mln_plugin_program_create`.
            unsafe { sys::mln_plugin_program_release(self.raw) };
        }
    }
}

impl ProgramHandle for CProgram {
    fn buffer_id(&self, name: &str) -> Result<u32> {
        let mut out = 0u32;
        // SAFETY: `self.raw` is a live program handle and `out` is writable.
        check_status(unsafe {
            sys::mln_plugin_program_buffer_id(self.raw, sys::mln_buffer_view::from_str(name), &raw mut out)
        })?;
        Ok(out)
    }

    fn texture_slot(&self, name: &str) -> Result<u32> {
        let mut out = 0u32;
        // SAFETY: `self.raw` is a live program handle and `out` is writable.
        check_status(unsafe {
            sys::mln_plugin_program_texture_slot(self.raw, sys::mln_buffer_view::from_str(name), &raw mut out)
        })?;
        Ok(out)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) fn create_program(desc: &ProgramDesc<'_>) -> Result<Program> {
    let mut block_members_storage: Vec<Vec<sys::mln_plugin_block_member>> = Vec::with_capacity(desc.buffers.len());
    let mut block_descs: Vec<Option<sys::mln_plugin_block_desc>> = Vec::with_capacity(desc.buffers.len());
    for buf in desc.buffers {
        if let Some(block) = buf.block {
            let members: Vec<sys::mln_plugin_block_member> = block
                .members
                .iter()
                .map(|m| {
                    let (type_, array_length) = block_member_type_to_raw(m.ty);
                    sys::mln_plugin_block_member {
                        name: sys::mln_buffer_view::from_str(m.name),
                        type_,
                        array_length,
                        offset: m.offset,
                    }
                })
                .collect();
            block_members_storage.push(members);
            let Some(stored) = block_members_storage.last() else {
                block_descs.push(None);
                continue;
            };
            block_descs.push(Some(sys::mln_plugin_block_desc {
                size: size_of::<sys::mln_plugin_block_desc>() as u32,
                name: sys::mln_buffer_view::from_str(block.name),
                byte_size: block.byte_size,
                members: if stored.is_empty() { core::ptr::null() } else { stored.as_ptr() },
                member_count: stored.len(),
            }));
        } else {
            block_descs.push(None);
        }
    }

    let raw_buffers: Vec<sys::mln_plugin_buffer_desc> = desc
        .buffers
        .iter()
        .zip(block_descs.iter())
        .map(|(buf, block)| {
            let (variants, variant_define) = variants_to_raw(buf.variants);
            sys::mln_plugin_buffer_desc {
                size: size_of::<sys::mln_plugin_buffer_desc>() as u32,
                name: sys::mln_buffer_view::from_str(buf.name),
                kind: buffer_kind_to_raw(buf.kind),
                slot: buf.slot,
                stages: shader_stages_to_raw(buf.stages),
                variants,
                variant_define,
                block: block.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
                storage_stride: buf.storage_stride,
            }
        })
        .collect();

    let raw_attrs: Vec<sys::mln_plugin_attribute_desc> = desc
        .attributes
        .iter()
        .map(|a| {
            let (variants, variant_define) = variants_to_raw(a.variants);
            sys::mln_plugin_attribute_desc {
                size: size_of::<sys::mln_plugin_attribute_desc>() as u32,
                name: sys::mln_buffer_view::from_str(a.name),
                format: attribute_format_to_raw(a.format),
                variants,
                variant_define,
            }
        })
        .collect();

    let raw_inst_attrs: Vec<sys::mln_plugin_attribute_desc> = desc
        .instance_attributes
        .iter()
        .map(|a| {
            let (variants, variant_define) = variants_to_raw(a.variants);
            sys::mln_plugin_attribute_desc {
                size: size_of::<sys::mln_plugin_attribute_desc>() as u32,
                name: sys::mln_buffer_view::from_str(a.name),
                format: attribute_format_to_raw(a.format),
                variants,
                variant_define,
            }
        })
        .collect();

    let raw_textures: Vec<sys::mln_plugin_texture_desc> = desc
        .textures
        .iter()
        .map(|t| {
            let (variants, variant_define) = variants_to_raw(t.variants);
            sys::mln_plugin_texture_desc {
                size: size_of::<sys::mln_plugin_texture_desc>() as u32,
                name: sys::mln_buffer_view::from_str(t.name),
                read: texture_read_to_raw(t.read),
                stages: shader_stages_to_raw(t.stages),
                variants,
                variant_define,
            }
        })
        .collect();

    let raw_props: Vec<sys::mln_buffer_view> =
        desc.properties.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect();

    let raw_wgsl = desc.wgsl.map(|w| sys::mln_plugin_wgsl_source {
        size: size_of::<sys::mln_plugin_wgsl_source>() as u32,
        vertex: sys::mln_buffer_view::from_str(w.vertex),
        fragment: sys::mln_buffer_view::from_str(w.fragment),
        prelude: sys::mln_buffer_view::from_str(w.prelude),
    });

    let raw_msl = desc.msl.map(|m| sys::mln_plugin_msl_source {
        size: size_of::<sys::mln_plugin_msl_source>() as u32,
        vertex_main_function: sys::mln_buffer_view::from_str(m.vertex_main_function),
        fragment_main_function: sys::mln_buffer_view::from_str(m.fragment_main_function),
        source: sys::mln_buffer_view::from_str(m.source),
        fast_math: m.fast_math,
    });

    let raw_glsl = desc.glsl.map(|g| sys::mln_plugin_glsl_source {
        size: size_of::<sys::mln_plugin_glsl_source>() as u32,
        vertex: sys::mln_buffer_view::from_str(g.vertex),
        fragment: sys::mln_buffer_view::from_str(g.fragment),
    });

    let mut member_name_vecs: Vec<Vec<sys::mln_buffer_view>> = Vec::new();
    let mut raw_member_precs: Vec<sys::mln_plugin_glsl_es_member_precision> = Vec::new();
    let mut attr_name_vecs: Vec<Vec<sys::mln_buffer_view>> = Vec::new();
    let mut raw_attr_precs: Vec<sys::mln_plugin_glsl_es_attribute_precision> = Vec::new();
    let mut raw_highp_samplers: Vec<sys::mln_buffer_view> = Vec::new();

    if let Some(es) = desc.glsl_es {
        for mp in es.member_precisions {
            let names: Vec<sys::mln_buffer_view> =
                mp.member_names.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect();
            member_name_vecs.push(names);
        }
        for (mp, names) in es.member_precisions.iter().zip(member_name_vecs.iter()) {
            raw_member_precs.push(sys::mln_plugin_glsl_es_member_precision {
                block_name: sys::mln_buffer_view::from_str(mp.block_name),
                precision: glsl_precision_to_raw(mp.precision),
                member_names: if names.is_empty() { core::ptr::null() } else { names.as_ptr() },
                member_count: names.len(),
            });
        }
        for ap in es.attribute_precisions {
            let names: Vec<sys::mln_buffer_view> =
                ap.attribute_names.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect();
            attr_name_vecs.push(names);
        }
        for (ap, names) in es.attribute_precisions.iter().zip(attr_name_vecs.iter()) {
            raw_attr_precs.push(sys::mln_plugin_glsl_es_attribute_precision {
                precision: glsl_precision_to_raw(ap.precision),
                attribute_names: if names.is_empty() { core::ptr::null() } else { names.as_ptr() },
                attribute_count: names.len(),
            });
        }
        raw_highp_samplers = es.highp_samplers.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect();
    }

    let raw_glsl_es = desc.glsl_es.map(|es| sys::mln_plugin_glsl_es_source {
        size: size_of::<sys::mln_plugin_glsl_es_source>() as u32,
        vertex: sys::mln_buffer_view::from_str(es.vertex),
        fragment: sys::mln_buffer_view::from_str(es.fragment),
        member_precisions: if raw_member_precs.is_empty() { core::ptr::null() } else { raw_member_precs.as_ptr() },
        member_precision_count: raw_member_precs.len(),
        attribute_precisions: if raw_attr_precs.is_empty() { core::ptr::null() } else { raw_attr_precs.as_ptr() },
        attribute_precision_count: raw_attr_precs.len(),
        highp_samplers: if raw_highp_samplers.is_empty() { core::ptr::null() } else { raw_highp_samplers.as_ptr() },
        highp_sampler_count: raw_highp_samplers.len(),
    });

    let raw_desc = sys::mln_plugin_program_desc {
        size: size_of::<sys::mln_plugin_program_desc>() as u32,
        name: sys::mln_buffer_view::from_str(desc.name),
        buffers: if raw_buffers.is_empty() { core::ptr::null() } else { raw_buffers.as_ptr() },
        buffer_count: raw_buffers.len(),
        has_paint_params: desc.paint_params.is_some(),
        paint_params_stages: desc.paint_params.map_or(0, shader_stages_to_raw),
        projection: projection_mode_to_raw(desc.projection),
        attributes: if raw_attrs.is_empty() { core::ptr::null() } else { raw_attrs.as_ptr() },
        attribute_count: raw_attrs.len(),
        instance_attributes: if raw_inst_attrs.is_empty() { core::ptr::null() } else { raw_inst_attrs.as_ptr() },
        instance_attribute_count: raw_inst_attrs.len(),
        textures: if raw_textures.is_empty() { core::ptr::null() } else { raw_textures.as_ptr() },
        texture_count: raw_textures.len(),
        properties: if raw_props.is_empty() { core::ptr::null() } else { raw_props.as_ptr() },
        property_count: raw_props.len(),
        wgsl: raw_wgsl.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
        msl: raw_msl.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
        glsl: raw_glsl.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
        glsl_es: raw_glsl_es.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
    };

    let mut raw = sys::MLN_HANDLE_NULL;
    let mut diag = new_diagnostic();
    // SAFETY: All pointers in `raw_desc` reference local storage alive across this call.
    let status = unsafe { sys::mln_plugin_program_create(&raw const raw_desc, &raw mut raw, &raw mut diag) };
    check_diagnostic(status, &diag)?;
    Ok(Program::from_handle(Arc::new(CProgram { raw })))
}
