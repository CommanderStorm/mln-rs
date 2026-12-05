//! Safe, host-agnostic Rust Plugin SDK for MapLibre Native (`mln-rs`).
//!
//! This crate has zero dependencies on `mln_engine`, `mln_style`, `mln_gfx`,
//! or `mln_c`. A plugin crate written against `mln_plugin` registers directly
//! into `mln_engine::RegistryBuilder` (native and Wasm) or over the C Plugin
//! ABI via `mln_plugin_c`.

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

#[doc(hidden)]
pub mod backend;
pub mod error;
pub mod expression;
pub mod extension;
pub mod layer;
pub mod program;
pub mod projection;
pub mod shaders;
pub mod source;
pub mod types;

pub use error::{Error, Result, Status};
pub use expression::{
    ExprArg, ExprCamera, ExprCapabilities, ExprEvalCx, ExprOverloadDesc, ExprParams, ExprType, ExprValue,
    ExpressionPlugin,
};
pub use extension::{
    CompiledExpr, ExprCompileCx, MemberPlace, PluginRegistrar, Routes, StyleMember, StyleView, TargetRouter,
};
pub use layer::{
    AfterGpu, AfterGpuRef, Composite, DecodedImage, DrawGroup, Draws, EvaluateCx, EvaluatedLayer, Evaluation, Frame,
    FrameQueryCx, GroundHeights, Hit, HitCx, HitInfo, Host, ImageAlpha, IndexBuffer, LayerBlend, LayerDesc,
    LayerInstance, LayerPlugin, LayoutResource, LendParameters, LoadedFeatureInfo, LoadedResource, Mesh, MeshDesc,
    PaintAttributes, PrepareCx, PropertyDefault, PropertyDesc, PropertyScope, RasterTileInfo, ResourceBuilder,
    ResourceDecodeCx, ResourceId, ResourceUse, Resources, Target, Texture, Tile, TileBuildCx, TileCx, TileGeometry,
    TileGeometryBuilder, UpdateCx, VertexAttribute, VertexBinding, VertexBuffer, View, WeakResource,
};
pub use program::{
    AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind,
    GlslEsAttributePrecision, GlslEsMemberPrecision, GlslEsSource, GlslPrecision, GlslSource, MslSource, Program,
    ProgramDesc, ProjectionMode, ShaderStages, TextureDesc, TextureRead, Variants, WgslSource,
};
pub use projection::{
    CrsBounds, CrsPoint, DistanceMetric, MEAN_EARTH_RADIUS_M, ProjectionDesc, ProjectionPlugin, TileMatrixSet,
};
pub use source::{
    GeometrySourceOptions, RasterDemSourceOptions, SourceKindOptions, SourcePlugin, SourceTypeOptions, TileCancelInfo,
    TileFetchInfo, TileRequest, TileResponse,
};
pub use types::{
    Alignment, CanonicalTileId, CollisionItem, CollisionShape, CollisionShapeKind, Color, ColorMode, CullFaceMode,
    CullFaceSide, CullFaceWinding, D3d12Encoder, D3d12Pass, DepthMode, DrawMode, DrawOptions, DrawRange, FeatureId,
    FeatureType, FrameInfo, GpuEnd, LatLng, LatLngBounds, LayerInput, LendAt, LendEncoder, LendFrame, LendPass,
    LendStage, LightAnchor, LightInfo, MapMode, MetalEncoder, MetalPass, OpenGlEncoder, OpenGlPass, OverlapMode,
    PlacementItemState, PlacementParams, PointI16, ProjectedPoint, ProjectionUbo, ProjectionVariant, RasterEncoding,
    RenderBackend, RenderPasses, SamplerState, ScreenPoint, SharedTargetInfo, StyleImageInfo, TILE_EXTENT, TerrainMode,
    TextureChannelType, TextureFilter, TextureFormat, TextureWrap, TileChanges, TileId, TileNecessity, TileOrder,
    TileScheme, TileTimes, TileTransform, Vec2, ViewInfo, VulkanContextDescriptor, VulkanEncoder, VulkanPass,
    WebGpuEncoder,
};
