//! The parts a layer shows, from the bottom up, and where each lies on the
//! ground around an anchor of its position.

use mln_plugin::{Color, EvaluatedLayer, View};

use crate::anchor::Anchor;
use crate::layer::{
    SLOT_ACCURACY_BORDER_COLOR, SLOT_ACCURACY_BORDER_WIDTH, SLOT_ACCURACY_COLOR, SLOT_ACCURACY_RADIUS, SLOT_BEARING,
    SLOT_BEARING_ACCURACY, SLOT_BEARING_ACCURACY_COLOR, SLOT_BEARING_ACCURACY_RADIUS, SLOT_BEARING_ARROW_COLOR,
    SLOT_BEARING_RADIUS, SLOT_BEARING_VISIBLE, SLOT_BORDER_COLOR, SLOT_BORDER_WIDTH, SLOT_COLOR,
    SLOT_PERSPECTIVE_COMPENSATION, SLOT_RADIUS, SLOT_SHADOW_COLOR, SLOT_SHADOW_RADIUS, SLOT_TILT_DISPLACEMENT,
};
use crate::program::PartDraw;

/// A part's shape, as the program draws it in its unit square.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// A disc of radius 1 with a border inside its edge.
    Disc = 0,
    /// A sector of the unit disc about north, which fades outward.
    Sector = 1,
    /// A soft disc.
    Shadow = 2,
    /// An arrow pointing north.
    Arrow = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Ground,
    Lifted,
    Dropped,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Radius {
    Pixels(f32),
    Meters(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Border {
    Pixels(f32),
    Share(f32),
}

impl Border {
    fn is_positive(self) -> bool {
        match self {
            Self::Pixels(width) | Self::Share(width) => width > 0.0,
        }
    }
}

/// One of the shapes a layer draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Part {
    pub(crate) shape: Shape,
    place: Place,
    radius: Radius,
    turns: bool,
    border_width: Border,
    half_width: f32,
    fill: Color,
    border: Color,
    pub(crate) hit: bool,
}

impl Part {
    /// Where a query hits the part, in its unit square: the arrow's triangle,
    /// or a polygon inside the disc.
    pub(crate) fn outline(&self) -> Vec<[f64; 2]> {
        if self.shape == Shape::Arrow {
            return vec![[0.0, -1.0], [0.39, -0.28], [-0.39, -0.28]];
        }
        let sides = 24;
        (0..sides)
            .map(|i| {
                let (sin, cos) = (f64::from(i) * std::f64::consts::TAU / f64::from(sides)).sin_cos();
                [cos, sin]
            })
            .collect()
    }
}

/// Snapshot of evaluated paint inputs controlling which parts draw.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PaintValues {
    pub(crate) bearing_visible: bool,
    pub(crate) bearing_radius: f32,
    pub(crate) bearing_arrow_color: Color,
    pub(crate) bearing_accuracy: f32,
    pub(crate) bearing_accuracy_radius: f32,
    pub(crate) bearing_accuracy_color: Color,
    pub(crate) accuracy_radius: f32,
    pub(crate) accuracy_color: Color,
    pub(crate) accuracy_border_width: f32,
    pub(crate) accuracy_border_color: Color,
    pub(crate) radius: f32,
    pub(crate) color: Color,
    pub(crate) border_width: f32,
    pub(crate) border_color: Color,
    pub(crate) shadow_radius: f32,
    pub(crate) shadow_color: Color,
}

impl PaintValues {
    fn from_evaluated(evaluated: EvaluatedLayer<'_>) -> Self {
        let f = |slot| evaluated.paint_f32(slot).unwrap_or(0.0);
        let c = |slot| evaluated.paint_color(slot).unwrap_or(Color::TRANSPARENT);
        Self {
            bearing_visible: evaluated.paint_bool(SLOT_BEARING_VISIBLE).unwrap_or(false),
            bearing_radius: f(SLOT_BEARING_RADIUS),
            bearing_arrow_color: c(SLOT_BEARING_ARROW_COLOR),
            bearing_accuracy: f(SLOT_BEARING_ACCURACY),
            bearing_accuracy_radius: f(SLOT_BEARING_ACCURACY_RADIUS),
            bearing_accuracy_color: c(SLOT_BEARING_ACCURACY_COLOR),
            accuracy_radius: f(SLOT_ACCURACY_RADIUS),
            accuracy_color: c(SLOT_ACCURACY_COLOR),
            accuracy_border_width: f(SLOT_ACCURACY_BORDER_WIDTH),
            accuracy_border_color: c(SLOT_ACCURACY_BORDER_COLOR),
            radius: f(SLOT_RADIUS),
            color: c(SLOT_COLOR),
            border_width: f(SLOT_BORDER_WIDTH),
            border_color: c(SLOT_BORDER_COLOR),
            shadow_radius: f(SLOT_SHADOW_RADIUS),
            shadow_color: c(SLOT_SHADOW_COLOR),
        }
    }
}

/// The parts that `evaluated` shows, from the bottom up.
pub(crate) fn parts(evaluated: EvaluatedLayer<'_>) -> Vec<Part> {
    parts_from_values(&PaintValues::from_evaluated(evaluated))
}

pub(crate) fn parts_from_values(paint: &PaintValues) -> Vec<Part> {
    let make = |shape, place, radius, fill| Part {
        shape,
        place,
        radius,
        turns: true,
        border_width: Border::Pixels(0.0),
        half_width: 0.0,
        fill,
        border: Color::TRANSPARENT,
        hit: false,
    };

    let accuracy = Part {
        turns: false,
        border_width: Border::Pixels(paint.accuracy_border_width.max(0.0)),
        border: paint.accuracy_border_color,
        ..make(Shape::Disc, Place::Ground, Radius::Meters(paint.accuracy_radius.max(0.0)), paint.accuracy_color)
    };
    let half_width = paint.bearing_accuracy.clamp(0.0, 180.0).to_radians();
    let sector = Part {
        half_width,
        ..make(
            Shape::Sector,
            Place::Ground,
            Radius::Pixels(if half_width > 0.0 { paint.bearing_accuracy_radius.max(0.0) } else { 0.0 }),
            paint.bearing_accuracy_color,
        )
    };
    let shadow = make(Shape::Shadow, Place::Dropped, Radius::Pixels(paint.shadow_radius.max(0.0)), paint.shadow_color);
    let arrow = Part {
        hit: true,
        ..make(Shape::Arrow, Place::Lifted, Radius::Pixels(paint.bearing_radius.max(0.0)), paint.bearing_arrow_color)
    };
    let (radius, border) = (paint.radius.max(0.0), paint.border_width.max(0.0));
    let outer = if radius > 0.0 { radius + border } else { 0.0 };
    let puck = Part {
        border_width: Border::Share(if outer > 0.0 { border / outer } else { 0.0 }),
        border: paint.border_color,
        hit: true,
        ..make(Shape::Disc, Place::Lifted, Radius::Pixels(outer), paint.color)
    };

    let heading = [sector, arrow].map(|part| paint.bearing_visible.then_some(part));
    [Some(accuracy), heading[0], Some(shadow), heading[1], Some(puck)]
        .into_iter()
        .flatten()
        .filter(|part| part.fill.a > 0.0 || (part.border.a > 0.0 && part.border_width.is_positive()))
        .filter(|part| match part.radius {
            Radius::Pixels(r) | Radius::Meters(r) => r > 0.0,
        })
        .collect()
}

/// The ground around an anchor of a layer's position, as a view sees it.
pub(crate) struct Ground {
    point: [f64; 2],
    height: f64,
    pixel: f64,
    meter: f64,
    lift: [f64; 2],
    heading: (f64, f64),
}

impl Ground {
    pub(crate) fn new(evaluated: EvaluatedLayer<'_>, view: View<'_>, anchor: &Anchor) -> Self {
        let info = view.info();
        let farther = anchor.distance / info.camera_to_center_distance;
        let compensation =
            f64::from(evaluated.paint_f32(SLOT_PERSPECTIVE_COMPENSATION).unwrap_or(0.85).clamp(0.0, 1.0));
        let scale = 1.0 - compensation + farther * compensation;
        let pixel = scale * anchor.pixels_to_tile_units;

        let up = -info.angle_rad;
        let tilt_disp = f64::from(evaluated.paint_f32(SLOT_TILT_DISPLACEMENT).unwrap_or(0.0).max(0.0));
        let lift = info.pitch_rad * tilt_disp * farther * pixel;
        let bearing_deg = f64::from(evaluated.paint_rotation_degrees(SLOT_BEARING).unwrap_or(0.0));
        Self {
            point: anchor.point,
            height: anchor.height,
            pixel,
            meter: anchor.tile_units_per_meter,
            lift: [up.sin() * lift, -up.cos() * lift],
            heading: bearing_deg.to_radians().sin_cos(),
        }
    }

    pub(crate) fn square(&self, part: &Part) -> [[f64; 2]; 3] {
        let [x, y] = self.point;
        let [dx, dy] = self.lift;
        let center = match part.place {
            Place::Ground => [x, y],
            Place::Lifted => [x + dx, y + dy],
            Place::Dropped => [x - dx, y - dy],
        };
        let radius = match part.radius {
            Radius::Pixels(r) => f64::from(r) * self.pixel,
            Radius::Meters(r) => f64::from(r) * self.meter,
        };
        let (sin, cos) = if part.turns { self.heading } else { (0.0, 1.0) };
        [center, [cos * radius, sin * radius], [-sin * radius, cos * radius]]
    }

    pub(crate) fn draw(&self, part: &Part, pixel_ratio: f32) -> PartDraw {
        let [center, axis_x, axis_y] = self.square(part).map(|v| v.map(|c| c as f32));
        let (border_width, share) = match part.border_width {
            Border::Pixels(w) => (w * pixel_ratio, 0.0),
            Border::Share(s) => (s, 1.0),
        };
        let [x, y] = self.point.map(|c| c as f32);
        PartDraw {
            style: [f32::from(part.shape as u8), border_width, part.half_width, share],
            fill: part.fill.to_premultiplied(),
            border: part.border.to_premultiplied(),
            ground: [x, y, self.height as f32, 0.0],
            center,
            axis_x,
            axis_y,
            pad1: 0.0,
            pad2: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shapes(paint: &PaintValues) -> Vec<(Shape, bool)> {
        parts_from_values(paint).into_iter().map(|part| (part.shape, part.hit)).collect()
    }

    #[test]
    fn the_parts_draw_from_the_bottom_up_and_only_with_a_size() {
        let mut paint = PaintValues {
            radius: 8.0,
            color: Color::BLACK,
            bearing_radius: 18.0,
            bearing_arrow_color: Color::WHITE,
            ..Default::default()
        };
        assert_eq!(vec![(Shape::Disc, true)], shapes(&paint));

        paint.bearing_visible = true;
        paint.accuracy_radius = 10.0;
        paint.accuracy_color = Color::BLACK;
        assert_eq!(vec![(Shape::Disc, false), (Shape::Arrow, true), (Shape::Disc, true)], shapes(&paint));

        // A sector shows with a width, and a shadow with a radius.
        paint.bearing_accuracy_radius = 30.0;
        paint.bearing_accuracy_color = Color::BLACK;
        paint.shadow_radius = 4.0;
        paint.shadow_color = Color::BLACK;
        assert_eq!(4, shapes(&paint).len());
        paint.bearing_accuracy = 20.0;
        let expected = [Shape::Disc, Shape::Sector, Shape::Shadow, Shape::Arrow, Shape::Disc];
        assert_eq!(expected.to_vec(), shapes(&paint).into_iter().map(|(shape, _)| shape).collect::<Vec<_>>());

        // A transparent puck shows only with a border that has a width.
        paint.color = Color::TRANSPARENT;
        paint.border_color = Color::BLACK;
        paint.border_width = 0.0;
        assert_eq!(Some(&(Shape::Arrow, true)), shapes(&paint).last());
        paint.border_width = 2.0;
        assert_eq!(Some(&(Shape::Disc, true)), shapes(&paint).last());

        paint.radius = 0.0;
        assert_eq!(Some(&(Shape::Arrow, true)), shapes(&paint).last());
    }
}
