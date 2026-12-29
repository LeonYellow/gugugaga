//! Pictures as rows of points, to put web pages into a picture of the window and to make them smaller.

use serde_json::Value;

pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Four bytes for each point.
    points: Vec<u8>,
}

impl Picture {
    pub fn read(file: &[u8]) -> Option<Self> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(file));
        decoder.set_transformations(
            png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
        );
        let mut reader = decoder.read_info().ok()?;
        let mut points = vec![0; reader.output_buffer_size()?];
        let about = reader.next_frame(&mut points).ok()?;
        (about.color_type == png::ColorType::Rgba).then_some(Self {
            width: about.width,
            height: about.height,
            points,
        })
    }

    pub fn write(&self) -> Option<Vec<u8>> {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_compression(png::Compression::Fast);
        encoder
            .write_header()
            .ok()?
            .write_image_data(&self.points)
            .ok()?;
        Some(file)
    }

    /// Puts a web page where it is on the window, leaving out what the interface covers.
    pub fn paint(&mut self, page: &Self, place: &Value, scale: f64) {
        let num = |value: &Value, name: &str| value[name].as_f64().unwrap_or(0.0) * scale;
        let left = num(place, "x").round().max(0.0) as u32;
        let top = num(place, "y").round().max(0.0) as u32;
        let holes: Vec<[f64; 5]> = place["holes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|hole| {
                let x = num(hole, "x");
                let y = num(hole, "y");
                let w = num(hole, "width");
                let h = num(hole, "height");
                let (to_x, to_y) = (x + w, y + h);
                (to_x > x.max(0.0) && to_y > y.max(0.0)).then_some([
                    x,
                    y,
                    to_x,
                    to_y,
                    num(hole, "radius"),
                ])
            })
            .collect();
        let covered = |x: u32, y: u32| {
            let (fx, fy) = (f64::from(x), f64::from(y));
            holes.iter().any(|&[from_x, from_y, to_x, to_y, round]| {
                // How far it is into the square of a corner, along each side.
                let into = |at: f64, from: f64, to: f64| {
                    (from + round - at).max(at - (to - round)).max(0.0)
                };
                fx >= from_x
                    && fx < to_x
                    && fy >= from_y
                    && fy < to_y
                    && into(fx, from_x, to_x).hypot(into(fy, from_y, to_y)) <= round.max(1e-9)
            })
        };
        let light = 1.0 - place["shade"].as_f64().unwrap_or(0.0);
        for y in 0..page.height.min(self.height.saturating_sub(top)) {
            for x in 0..page.width.min(self.width.saturating_sub(left)) {
                if !covered(x, y) {
                    let from = ((y * page.width + x) * 4) as usize;
                    let to = (((top + y) * self.width + left + x) * 4) as usize;
                    let (own, seen) = (&mut self.points[to..to + 4], &page.points[from..from + 4]);
                    for (own, seen) in own[..3].iter_mut().zip(seen) {
                        *own = (f64::from(*seen) * light) as u8;
                    }
                    own[3] = seen[3];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes() {
        let points = (0..4 * 2 * 4)
            .map(|it| if it % 4 == 3 { 255 } else { (it / 4) as u8 * 8 })
            .collect();
        let picture = Picture {
            width: 4,
            height: 2,
            points,
        };
        let again = Picture::read(&picture.write().unwrap()).unwrap();
        assert_eq!(again.points, picture.points);
    }

    #[test]
    fn ignores_negative_and_clips_partial_holes() {
        let mut canvas = Picture {
            width: 6,
            height: 1,
            points: vec![0; 6 * 4],
        };
        let page = Picture {
            width: 4,
            height: 1,
            points: vec![255; 4 * 4],
        };
        let place = serde_json::json!({
            "x": 2,
            "y": 0,
            "holes": [
                { "x": -10, "y": 0, "width": 10, "height": 1 },
                { "x": -2, "y": 0, "width": 3, "height": 1 }
            ]
        });
        canvas.paint(&page, &place, 1.0);
        let painted: Vec<bool> = (0..6).map(|x| canvas.points[x * 4] == 255).collect();
        // Hole 1 lies completely left of x=0; hole 2 covers only x=0 of the page (canvas x=2).
        assert_eq!(painted, [false, false, false, true, true, true]);
    }
}
