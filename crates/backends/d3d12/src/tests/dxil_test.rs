use mln_builtins::shaders::{every_program, projection_variants};
use mln_gfx::shaders::program::Program;
use mln_gfx::shaders::source::GlslSource;
use mln_glsl::variants::variants;

use crate::ShaderCompiler;

/// Every program the renderer draws with that has GLSL, with its GLSL.
fn programs() -> impl Iterator<Item = (&'static Program, &'static GlslSource)> {
    every_program().filter_map(|program| Some((program, program.sources.glsl?)))
}

/// The first bytes of a DXIL container.
const DXIL_MAGIC: &[u8] = b"DXBC";

/// A compiler without the disk cache, so that every program compiles.
fn compiler() -> ShaderCompiler {
    mln_gfx::disk_cache::set_directory(None);
    ShaderCompiler::new().unwrap_or_else(|error| panic!("{error}: put DXC's dxcompiler.dll on the DLL search path"))
}

// Every program compiles to DXIL, with every property per vertex, every
// property as a uniform, and each property alone as a uniform, in both
// projections.
#[test]
fn every_program_compiles_to_dxil() {
    let compiler = compiler();
    let mut failures = Vec::new();
    let mut compiled = 0;
    for (program, source) in programs() {
        for variant in variants(program, projection_variants(program), true) {
            let at = format!("{} ({})", program.name, variant.name);
            match compiler.compile_source(program, source, &variant.defines) {
                Ok(program) if program.vertex.starts_with(DXIL_MAGIC) && program.fragment.starts_with(DXIL_MAGIC) => {
                    compiled += 1;
                }
                Ok(_) => failures.push(format!("{at}: no DXIL")),
                Err(error) => failures.push(format!("{at}:\n{error}")),
            }
        }
    }
    assert!(failures.is_empty(), "{} of {} programs failed:\n{}", failures.len(), compiled + failures.len(), {
        failures.join("\n\n")
    });
}

// Only the pulled programs, and the symbols' SDF programs, which tell a
// halo from a fill by its instance, read the vertex or instance index, and
// so the base vertex and the first instance in naga's special constants.
#[test]
fn only_the_pulled_and_sdf_symbol_programs_read_the_draw_offsets() {
    let compiler = compiler();
    for (program, source) in programs() {
        for variant in variants(program, projection_variants(program), false) {
            let compiled = compiler.compile_source(program, source, &variant.defines).expect("the program");
            let reads = program.name.contains("Pulled")
                || ["SymbolSDFShader", "SymbolTextAndIconShader"].contains(&program.name);
            assert_eq!(compiled.reads_draw_offsets, reads, "{} ({})", program.name, variant.name);
        }
    }
}

// What a compiler compiles is in the disk cache, which the compilers of the
// next process load the same DXIL from, and a damaged entry compiles again.
#[test]
fn dxil_is_kept_in_the_disk_cache() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    mln_gfx::disk_cache::set_directory(Some(dir.path().to_owned()));
    let source = "float4 main(uint id : SV_VertexID) : SV_Position { return float4(id, 0, 0, 1); }";
    let compile = || {
        ShaderCompiler::new()
            .and_then(|compiler| compiler.compile_hlsl(mln_glsl::Stage::Vertex, source, "main"))
            .expect("the DXIL")
    };
    let entries = || -> Vec<_> {
        std::fs::read_dir(dir.path().join("d3d12"))
            .expect("the cache's directory")
            .map(|entry| entry.expect("an entry").path())
            .collect()
    };
    let compiled = compile();
    assert!(compiled.starts_with(DXIL_MAGIC));
    let [entry] = &entries()[..] else { panic!("one entry: {:?}", entries()) };
    assert_eq!(compile(), compiled, "loaded");

    std::fs::write(entry, b"damaged").expect("the damaged entry");
    assert_eq!(compile(), compiled, "compiled again");
    assert_ne!(std::fs::read(entry).expect("the entry"), b"damaged");
}
