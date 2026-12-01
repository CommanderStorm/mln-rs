//! The `showPadding` overlay: lines along the edges of the camera's padding
//! and a crosshair at the padded view's center, drawn over a render as GL
//! JS draws them, with scissored clears in its canvas's pixels.

use mln_style::bitmap::PremultipliedImage;

/// The camera's padding, in logical pixels from each edge of the view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Padding {
    pub top: f64,
    pub left: f64,
    pub bottom: f64,
    pub right: f64,
}

const TOP: [u8; 4] = [255, 0, 0, 255];
const BOTTOM: [u8; 4] = [0, 255, 0, 255];
const LEFT: [u8; 4] = [0, 0, 255, 255];
const RIGHT: [u8; 4] = [255, 0, 255, 255];
const CENTER: [u8; 4] = [0, 255, 255, 255];

/// How wide the padding's lines are, in logical pixels.
const LINE_WIDTH: f64 = 3.0;
/// How long and wide the crosshair's arms are, in logical pixels.
const CROSSHAIR_SIZE: f64 = 20.0;
const CROSSHAIR_WIDTH: f64 = 2.0;

/// Draws the overlay of `padding` over `image`, a render of a view
/// `pixel_ratio` physical pixels to the logical one.
pub(crate) fn draw(image: &mut PremultipliedImage, pixel_ratio: f64, padding: Padding) {
    let (width, height) = (f64::from(image.size.width) / pixel_ratio, f64::from(image.size.height) / pixel_ratio);
    // In GL's coordinates, up from the bottom-left corner, as GL JS draws.
    let mut rect = |x: f64, y: f64, w: f64, h: f64, color| fill(image, pixel_ratio, [x, y, w, h], color);
    let half = LINE_WIDTH / 2.0;
    rect(0.0, height - padding.top + half, width, LINE_WIDTH, TOP);
    rect(0.0, padding.bottom + half, width, LINE_WIDTH, BOTTOM);
    rect(padding.left - half, 0.0, LINE_WIDTH, height, LEFT);
    rect(width - padding.right - half, 0.0, LINE_WIDTH, height, RIGHT);
    let center_x = padding.left + (width - padding.left - padding.right) / 2.0;
    let center_y = padding.bottom + (height - padding.top - padding.bottom) / 2.0;
    let (arm, half_width) = (CROSSHAIR_SIZE / 2.0, CROSSHAIR_WIDTH / 2.0);
    rect(center_x - half_width, center_y - arm, CROSSHAIR_WIDTH, CROSSHAIR_SIZE, CENTER);
    rect(center_x - arm, center_y - half_width, CROSSHAIR_SIZE, CROSSHAIR_WIDTH, CENTER);
}

/// Fills the part of `image` within `rect`, `[x, y, width, height]` in
/// logical pixels up from the bottom-left corner, with `color`, as a
/// scissored clear does: each of the rectangle's numbers in physical pixels,
/// truncated toward zero, as WebGL takes them.
fn fill(image: &mut PremultipliedImage, pixel_ratio: f64, rect: [f64; 4], color: [u8; 4]) {
    let [x, y, w, h] = rect.map(|value| (value * pixel_ratio).trunc() as i64);
    let (image_width, image_height) = (i64::from(image.size.width), i64::from(image.size.height));
    let (left, right) = (x.max(0), (x + w).min(image_width));
    // Rows run down from the top.
    let (top, bottom) = ((image_height - y - h).max(0), (image_height - y).min(image_height));
    for row in top..bottom {
        for column in left..right {
            let at = ((row * image_width + column) * 4) as usize;
            image.data[at..at + 4].copy_from_slice(&color);
        }
    }
}

#[cfg(test)]
mod tests {
    use mln_style::size::Size;

    use super::*;

    fn pixel(image: &PremultipliedImage, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * image.size.width + x) * 4) as usize;
        image.data[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn the_lines_mark_the_padding_and_the_crosshair_its_center() {
        let mut image = PremultipliedImage::new(Size::new(100, 80));
        draw(&mut image, 1.0, Padding { top: 10.0, left: 20.0, bottom: 30.0, right: 40.0 });
        // The top line covers rows 80 - 10 + 1.5 = 71.5 to 74.5 up from the
        // bottom, truncated to 71 up to 74: rows 6 to 8 down from the top.
        assert_eq!(pixel(&image, 50, 6), TOP);
        assert_eq!(pixel(&image, 50, 8), TOP);
        assert_eq!(pixel(&image, 50, 9), [0; 4]);
        // The bottom line: 31 up to 34 from the bottom, rows 46 to 48.
        assert_eq!(pixel(&image, 50, 48), BOTTOM);
        // The left line: 18.5 truncated to 18, 3 wide.
        assert_eq!((pixel(&image, 18, 0), pixel(&image, 20, 0), pixel(&image, 21, 0)), (LEFT, LEFT, [0; 4]));
        // The right line: 100 - 40 - 1.5 = 58.5, truncated to 58.
        assert_eq!(pixel(&image, 58, 79), RIGHT);
        // The center of the padded view: x 40, y 30 + 20 = 50 up, 30 down.
        assert_eq!(pixel(&image, 40, 30), CENTER);
        assert_eq!(pixel(&image, 30, 30), CENTER);
        assert_eq!(pixel(&image, 40, 21), CENTER);
    }

    #[test]
    fn a_rectangle_off_the_image_is_cut_to_it() {
        let mut image = PremultipliedImage::new(Size::new(4, 4));
        fill(&mut image, 2.0, [-1.0, -1.0, 2.0, 2.0], TOP);
        assert_eq!(pixel(&image, 0, 3), TOP);
        assert_eq!(pixel(&image, 1, 3), TOP);
        assert_eq!(pixel(&image, 2, 3), [0; 4]);
        assert_eq!(pixel(&image, 0, 1), [0; 4]);
    }
}
