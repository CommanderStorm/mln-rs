//! Safe Rust Plugin SDK built exclusively on the MapLibre Native C Plugin ABI
//! (`registry.h`, `plugin_layer.h`, and `plugin_source.h`).
//!
//! This crate has zero Rust dependencies on `mln_engine`, `mln_style`, or
//! `mln_gfx`: plugins compiled against `mln_plugin` talk to the renderer solely
//! through `libmaplibre_native_c`'s C ABI symbols.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable))]
#![expect(unsafe_code, reason = "FFI wrappers over the MapLibre Native C Plugin ABI")]

pub mod error;
pub mod layer;
pub mod program;
pub mod registry;
pub mod source;
pub mod sys;
pub mod types;

pub use error::{Error, Result, Status};
pub use layer::{
    AfterGpu, AfterGpuRef, Composite, DrawGroup, Draws, EvaluateCx, EvaluatedLayer, Evaluation, Frame, FrameQueryCx,
    GroundHeights, Hit, HitCx, HitInfo, IndexBuffer, LayerBlend, LayerDesc, LayerInstance, LayerPlugin, LendEncoder,
    LendParameters, LendPass, LendStage, LoadedFeatureInfo, Mesh, MeshDesc, PaintAttributes, PrepareCx,
    PropertyDefault, PropertyDesc, PropertyScope, RasterTileInfo, Resources, Target, Texture, Tile, TileBuildCx,
    TileCx, TileGeometry, TileGeometryBuilder, UpdateCx, VertexAttribute, VertexBinding, VertexBuffer, View,
};
pub use program::{
    AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind,
    GlslEsAttributePrecision, GlslEsMemberPrecision, GlslEsSource, GlslPrecision, GlslSource, MslSource, Program,
    ProgramDesc, ProjectionMode, ShaderStages, TextureDesc, TextureRead, Variants, WgslSource,
};
pub use registry::{Registry, RegistryBuilder};
pub use source::{
    GeometrySourceOptions, RasterDemSourceOptions, SourceKindOptions, SourcePlugin, SourceTypeOptions, TileCancelInfo,
    TileFetchInfo, TileRequest, TileResponse, clear_source_tiles, clear_source_tiles_with_completion,
    invalidate_source_region, invalidate_source_region_with_completion, invalidate_source_tile,
    invalidate_source_tile_with_completion,
};
pub use types::{
    Alignment, CanonicalTileId, Color, ColorMode, CullFaceMode, CullFaceSide, CullFaceWinding, DepthMode, DrawMode,
    DrawOptions, DrawRange, FeatureType, FrameInfo, GpuEnd, LatLng, LatLngBounds, LayerInput, LendAt, MapMode,
    PointI16, ProjectedPoint, ProjectionUbo, ProjectionVariant, RasterEncoding, RenderBackend, RenderPasses,
    SamplerState, ScreenPoint, TerrainMode, TextureChannelType, TextureFilter, TextureFormat, TextureWrap, TileChanges,
    TileId, TileNecessity, TileOrder, TileScheme, TileTimes, TileTransform, Vec2, ViewInfo,
};
