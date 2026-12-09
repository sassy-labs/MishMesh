//! Drawing in screen space, over everything else: filled shapes, lines and text in pixels, turned
//! into the screen overlay's triangles (normalised device coordinates). The navigation cube, the
//! camera preview's frame and a camera view's passepartout are drawn with it.
//!
//! Text uses a small stroke font of capitals, digits and a little punctuation, drawn as lines so
//! it needs no font files or textures and stays sharp at any size.

use glam::Vec2;

use crate::gizmo::OverlayVertex;

/// Linear RGBA (the frame stores sRGB, so mid values come out lighter than they read here).
pub(crate) type Color = [f32; 4];

/// Screen-space triangles for a viewport `size` pixels large (origin top left).
pub(crate) struct Hud {
    size: Vec2,
    pub vertices: Vec<OverlayVertex>,
}

impl Hud {
    pub fn new(size: Vec2) -> Self {
        Self {
            size: size.max(Vec2::ONE),
            vertices: Vec::new(),
        }
    }

    fn vertex(&mut self, pixel: Vec2, color: Color) {
        let ndc = Vec2::new(
            pixel.x / self.size.x * 2.0 - 1.0,
            1.0 - pixel.y / self.size.y * 2.0,
        );
        self.vertices.push(OverlayVertex {
            position: [ndc.x, ndc.y, 0.0],
            color,
        });
    }

    pub fn triangle(&mut self, a: Vec2, b: Vec2, c: Vec2, color: Color) {
        self.vertex(a, color);
        self.vertex(b, color);
        self.vertex(c, color);
    }

    /// A convex polygon, filled.
    pub fn polygon(&mut self, points: &[Vec2], color: Color) {
        for i in 1..points.len().saturating_sub(1) {
            self.triangle(points[0], points[i], points[i + 1], color);
        }
    }

    pub fn rect(&mut self, min: Vec2, max: Vec2, color: Color) {
        self.polygon(
            &[min, Vec2::new(max.x, min.y), max, Vec2::new(min.x, max.y)],
            color,
        );
    }

    /// A rectangle with corners rounded by `radius`.
    pub fn rounded_rect(&mut self, min: Vec2, max: Vec2, radius: f32, color: Color) {
        let radius = radius.min((max - min).min_element() * 0.5).max(0.0);
        let mut points = Vec::with_capacity(24);
        for (corner, start) in [
            (Vec2::new(max.x - radius, min.y + radius), -0.25),
            (Vec2::new(max.x - radius, max.y - radius), 0.0),
            (Vec2::new(min.x + radius, max.y - radius), 0.25),
            (Vec2::new(min.x + radius, min.y + radius), 0.5),
        ] {
            for step in 0..=5 {
                let angle = (start + step as f32 / 20.0) * std::f32::consts::TAU;
                points.push(corner + Vec2::new(angle.cos(), angle.sin()) * radius);
            }
        }
        self.polygon(&points, color);
    }

    /// A rectangle's outline, `width` pixels wide, inside `min`..`max`.
    pub fn frame(&mut self, min: Vec2, max: Vec2, width: f32, color: Color) {
        self.rect(min, Vec2::new(max.x, min.y + width), color);
        self.rect(Vec2::new(min.x, max.y - width), max, color);
        self.rect(
            Vec2::new(min.x, min.y + width),
            Vec2::new(min.x + width, max.y - width),
            color,
        );
        self.rect(
            Vec2::new(max.x - width, min.y + width),
            Vec2::new(max.x, max.y - width),
            color,
        );
    }

    pub fn circle(&mut self, centre: Vec2, radius: f32, color: Color) {
        let points: Vec<Vec2> = (0..24)
            .map(|i| {
                let angle = i as f32 / 24.0 * std::f32::consts::TAU;
                centre + Vec2::new(angle.cos(), angle.sin()) * radius
            })
            .collect();
        self.polygon(&points, color);
    }

    /// A line `width` pixels wide with square ends half a width beyond its points, so strokes
    /// meet without gaps.
    pub fn line(&mut self, a: Vec2, b: Vec2, width: f32, color: Color) {
        let along = (b - a).normalize_or(Vec2::X) * (width * 0.5);
        let side = along.perp();
        let (a, b) = (a - along, b + along);
        self.polygon(&[a - side, b - side, b + side, a + side], color);
    }

    pub fn polyline(&mut self, points: &[Vec2], width: f32, color: Color) {
        for pair in points.windows(2) {
            self.line(pair[0], pair[1], width, color);
        }
    }

    /// Text `height` pixels tall (capitals), centred on `centre`, mapped through `place` (from
    /// the text's own pixels, origin at its centre, y down, to the screen) so it can lie on a
    /// turned surface.
    pub fn text_with(
        &mut self,
        text: &str,
        height: f32,
        color: Color,
        place: impl Fn(Vec2) -> Vec2,
    ) {
        let unit = height / GLYPH_HEIGHT;
        let width = text_width(text, height);
        let mut left = -width * 0.5;
        let stroke = (height * 0.14).max(1.0);
        for character in text.chars() {
            for stroke_points in glyph(character) {
                let points: Vec<Vec2> = stroke_points
                    .iter()
                    .map(|&(x, y)| {
                        place(Vec2::new(
                            left + x as f32 * unit,
                            (GLYPH_HEIGHT * 0.5 - y as f32) * unit,
                        ))
                    })
                    .collect();
                if points.len() == 1 {
                    self.line(points[0], points[0], stroke, color);
                } else {
                    self.polyline(&points, stroke, color);
                }
            }
            left += ADVANCE * unit;
        }
    }

    /// Text centred on `centre`, upright.
    pub fn text(&mut self, text: &str, centre: Vec2, height: f32, color: Color) {
        self.text_with(text, height, color, |offset| centre + offset);
    }
}

/// How wide `text` is at `height` pixels tall, without the last letter's spacing.
pub(crate) fn text_width(text: &str, height: f32) -> f32 {
    let count = text.chars().count() as f32;
    ((count * ADVANCE - (ADVANCE - GLYPH_WIDTH)) * height / GLYPH_HEIGHT).max(0.0)
}

/// The font's grid: glyphs are 4 units wide and 6 tall (capitals), advancing 6.
const GLYPH_WIDTH: f32 = 4.0;
const GLYPH_HEIGHT: f32 = 6.0;
const ADVANCE: f32 = 6.0;

/// A character's strokes, as points on the font's grid (x right, y up from the baseline).
/// Lower case shows as capitals; characters the font lacks show as a box.
fn glyph(character: char) -> Vec<Vec<(u8, u8)>> {
    let strokes = match character.to_ascii_uppercase() {
        'A' => "0004264440 0343",
        'B' => "00063645443303 3342413000",
        'C' => "4536160501103041",
        'D' => "00063645413000",
        'E' => "40000646 0333",
        'F' => "000646 0333",
        'G' => "45361605011030414323",
        'H' => "0006 4046 0343",
        'I' => "1030 2026 1636",
        'J' => "4641301001",
        'K' => "0006 4602 1340",
        'L' => "060040",
        'M' => "0006234640",
        'N' => "00064046",
        'O' => "100105163645413010",
        'P' => "00063645443303",
        'Q' => "100105163645413010 2240",
        'R' => "00063645443303 3340",
        'S' => "453616050413334241301001",
        'T' => "0646 2026",
        'U' => "060110304146",
        'V' => "062046",
        'W' => "0610233046",
        'X' => "0046 0640",
        'Y' => "062346 2320",
        'Z' => "06460040",
        '0' => "100105163645413010 0145",
        '1' => "152620 1030",
        '2' => "05163645440040",
        '3' => "05163645443323 334241301001",
        '4' => "30360242",
        '5' => "460603334241301001",
        '6' => "4536160501103041423303",
        '7' => "064620",
        '8' => "13040516364544331302011030414233",
        '9' => "0110304145361605041343",
        '-' => "1333",
        '_' => "0040",
        '.' => "2020",
        ':' => "2121 2525",
        '/' => "0046",
        '(' => "3625212030",
        ')' => "1625232010",
        '+' => "0343 2125",
        '\'' => "2624",
        '"' => "1614 3634",
        '*' => "1234 1432 2125",
        '°' => "2635241526",
        '%' => "0046 0505 4141",
        ',' => "2110",
        '·' => "2323",
        ' ' => "",
        _ => "0004444000",
    };
    strokes
        .split_whitespace()
        .map(|stroke| {
            stroke
                .as_bytes()
                .chunks(2)
                .map(|pair| (pair[0] - b'0', pair[1] - b'0'))
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_stays_on_its_grid() {
        for character in (b' '..=b'~').map(char::from) {
            for stroke in glyph(character) {
                assert!(!stroke.is_empty());
                for (x, y) in stroke {
                    assert!(
                        f32::from(x) <= GLYPH_WIDTH && f32::from(y) <= GLYPH_HEIGHT,
                        "{character:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn text_is_centred() {
        let mut hud = Hud::new(Vec2::new(200.0, 100.0));
        hud.text("TOP", Vec2::new(100.0, 50.0), 12.0, [1.0; 4]);
        let xs: Vec<f32> = hud.vertices.iter().map(|v| v.position[0]).collect();
        let (min, max) = xs
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        assert!((min + max).abs() < 0.02, "{min} {max}");
        assert!((max - min) * 100.0 > text_width("TOP", 12.0));
    }
}
