use crate::gfx_types::{DrawModeType, PrimitiveType};

/// A primitive type and its point size or line width, made by the
/// constructor function of its type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawMode {
    pub kind: DrawModeType,
    pub size: f32,
}

impl DrawMode {
    #[expect(non_snake_case, reason = "`DrawMode::Lines(width)` reads as the draw mode's variant")]
    #[must_use]
    pub fn Lines(line_width: f32) -> DrawMode {
        debug_assert!(line_width > 0.0);
        DrawMode { kind: DrawModeType::Lines, size: line_width }
    }

    #[expect(non_snake_case, reason = "`DrawMode::Triangles()` reads as the draw mode's variant")]
    #[must_use]
    pub fn Triangles() -> DrawMode {
        DrawMode { kind: DrawModeType::Triangles, size: 0.0 }
    }

    #[expect(non_snake_case, reason = "`DrawMode::TriangleStrip()` reads as the draw mode's variant")]
    #[must_use]
    pub fn TriangleStrip() -> DrawMode {
        DrawMode { kind: DrawModeType::TriangleStrip, size: 0.0 }
    }

    #[must_use]
    pub fn primitive_type(self) -> PrimitiveType {
        match self.kind {
            DrawModeType::Points => PrimitiveType::Point,
            DrawModeType::Lines | DrawModeType::LineLoop | DrawModeType::LineStrip => PrimitiveType::Line,
            _ => PrimitiveType::Triangle,
        }
    }
}
