//! Characters that are parts of a picture: blocks, and the lines of frames. They have to meet those
//! in the cells around them, while the letters of a font leave room between the rows.

use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext, CGMutablePath, CGPath};

use crate::theme::Rgb;
use crate::zoom;

/// What a line of a frame is like on its way from the middle of a cell to one side.
#[derive(Clone, Copy, PartialEq)]
enum Arm {
    None,
    Light,
    Heavy,
    Double,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// Filled parts, with this much of the colour in them.
    Parts(Vec<CGRect>, f64),
    /// A line around a corner, this thick.
    Bend([CGPoint; 3], f64),
}

/// Edges lie on whole pixels, or two that meet would let the background through.
fn snap(at: f64) -> f64 {
    zoom::pixel(at)
}

fn between(left: f64, top: f64, right: f64, bottom: f64) -> CGRect {
    let (left, top) = (snap(left), snap(top));
    let size = CGSize::new(snap(right) - left, snap(bottom) - top);
    CGRect::new(CGPoint::new(left, top), size)
}

/// How a character is drawn in its cell. None for all that are letters.
pub fn shape(letter: char, cell: CGRect) -> Option<Shape> {
    match letter {
        '\u{2580}'..='\u{259f}' => Some(block(letter, cell)),
        '╭' | '╮' | '╯' | '╰' => Some(bend(letter, cell)),
        '\u{2500}'..='\u{257f}' => Some(Shape::Parts(frame(arms(letter)?, cell), 1.0)),
        _ => None,
    }
}

fn block(letter: char, cell: CGRect) -> Shape {
    let (x, y) = (cell.origin.x, cell.origin.y);
    let (width, height) = (cell.size.width, cell.size.height);
    // Edges as shares of the cell.
    let part = |left: f64, top: f64, right: f64, bottom: f64| {
        between(
            x + left * width,
            y + top * height,
            x + right * width,
            y + bottom * height,
        )
    };
    let eighths = |first: char| f64::from(u32::from(letter) - u32::from(first)) / 8.0;
    let quarters = |all: [bool; 4]| {
        let places = [(0.0, 0.0), (0.5, 0.0), (0.0, 0.5), (0.5, 0.5)];
        let there = places.iter().zip(all).filter(|it| it.1);
        there
            .map(|(at, _)| part(at.0, at.1, at.0 + 0.5, at.1 + 0.5))
            .collect()
    };
    let (yes, no) = (true, false);
    let parts = match letter {
        '▀' => vec![part(0.0, 0.0, 1.0, 0.5)],
        '▁'..='█' => vec![part(0.0, 1.0 - eighths('▀'), 1.0, 1.0)],
        '▉'..='▏' => vec![part(0.0, 0.0, 1.0 - eighths('█'), 1.0)],
        '▐' => vec![part(0.5, 0.0, 1.0, 1.0)],
        '░' => return Shape::Parts(vec![part(0.0, 0.0, 1.0, 1.0)], 0.25),
        '▒' => return Shape::Parts(vec![part(0.0, 0.0, 1.0, 1.0)], 0.5),
        '▓' => return Shape::Parts(vec![part(0.0, 0.0, 1.0, 1.0)], 0.75),
        '▔' => vec![part(0.0, 0.0, 1.0, 0.125)],
        '▕' => vec![part(0.875, 0.0, 1.0, 1.0)],
        '▖' => quarters([no, no, yes, no]),
        '▗' => quarters([no, no, no, yes]),
        '▘' => quarters([yes, no, no, no]),
        '▙' => quarters([yes, no, yes, yes]),
        '▚' => quarters([yes, no, no, yes]),
        '▛' => quarters([yes, yes, yes, no]),
        '▜' => quarters([yes, yes, no, yes]),
        '▝' => quarters([no, yes, no, no]),
        '▞' => quarters([no, yes, yes, no]),
        _ => quarters([no, yes, yes, yes]),
    };
    Shape::Parts(parts, 1.0)
}

/// The arms of a line character: up, right, down and left. The rare ones that change on the way or
/// have gaps are left to the font.
fn arms(letter: char) -> Option<[Arm; 4]> {
    // By weight: across, down, the four corners, the four junctions, and the crossing.
    const ALL: [(&str, Arm); 3] = [
        ("─│┌┐└┘├┤┬┴┼", Arm::Light),
        ("━┃┏┓┗┛┣┫┳┻╋", Arm::Heavy),
        ("═║╔╗╚╝╠╣╦╩╬", Arm::Double),
    ];
    const SIDES: [[u8; 4]; 11] = [
        [0, 1, 0, 1],
        [1, 0, 1, 0],
        [0, 1, 1, 0],
        [0, 0, 1, 1],
        [1, 1, 0, 0],
        [1, 0, 0, 1],
        [1, 1, 1, 0],
        [1, 0, 1, 1],
        [0, 1, 1, 1],
        [1, 1, 0, 1],
        [1, 1, 1, 1],
    ];
    let toward = |sides: [u8; 4], arm: Arm| sides.map(|it| if it == 1 { arm } else { Arm::None });
    let half = |index: usize, arm: Arm| {
        let mut sides = [0; 4];
        sides[index] = 1;
        toward(sides, arm)
    };
    let found = ALL.iter().find_map(|(letters, arm)| {
        let at = letters.chars().position(|it| it == letter)?;
        Some(toward(SIDES[at], *arm))
    });
    found.or(match letter {
        '╴' => Some(half(3, Arm::Light)),
        '╵' => Some(half(0, Arm::Light)),
        '╶' => Some(half(1, Arm::Light)),
        '╷' => Some(half(2, Arm::Light)),
        '╸' => Some(half(3, Arm::Heavy)),
        '╹' => Some(half(0, Arm::Heavy)),
        '╺' => Some(half(1, Arm::Heavy)),
        '╻' => Some(half(2, Arm::Heavy)),
        _ => None,
    })
}

fn thin(cell: CGRect) -> f64 {
    snap(cell.size.height / 18.0).max(1.0)
}

/// The middle of the lines in a cell.
fn middle(cell: CGRect, thick: f64) -> CGPoint {
    CGPoint::new(
        snap(cell.origin.x + (cell.size.width - thick) / 2.0) + thick / 2.0,
        snap(cell.origin.y + (cell.size.height - thick) / 2.0) + thick / 2.0,
    )
}

fn frame([up, right, down, left]: [Arm; 4], cell: CGRect) -> Vec<CGRect> {
    let thin = thin(cell);
    let at = middle(cell, thin);
    let (start, end) = (
        cell.origin,
        CGPoint::new(
            cell.origin.x + cell.size.width,
            cell.origin.y + cell.size.height,
        ),
    );
    let half = |arm: Arm| match arm {
        Arm::None => 0.0,
        Arm::Light | Arm::Double => thin / 2.0,
        Arm::Heavy => thin,
    };
    let apart = 1.5 * thin;
    let mut parts = Vec::new();
    // Goes from the middle to a side: right and down when `way` is 1, left and up when it is -1.
    let mut arm = |arm: Arm, across: bool, way: f64, before: Arm, after: Arm| {
        let (middle, other, side) = match (across, way > 0.0) {
            (true, true) => (at.x, at.y, end.x),
            (true, false) => (at.x, at.y, start.x),
            (false, true) => (at.y, at.x, end.y),
            (false, false) => (at.y, at.x, start.y),
        };
        let mut stroke = |from: f64, beside: f64, half: f64| {
            let (low, high) = (from.min(side), from.max(side));
            parts.push(if across {
                between(low, beside - half, high, beside + half)
            } else {
                between(beside - half, low, beside + half, high)
            });
        };
        match arm {
            Arm::None => {}
            Arm::Light | Arm::Heavy => {
                // As far back as those it meets are thick, so that corners are whole.
                let back = half(before).max(half(after));
                stroke(middle - way * back, other, half(arm));
            }
            Arm::Double => {
                // Each of the two lines ends at the nearer or the farther one of those it meets.
                let begins = |near: Arm, far: Arm| match (near, far) {
                    (Arm::None, Arm::None) => 0.0,
                    (Arm::None, _) => -(apart + thin / 2.0),
                    _ => apart - thin / 2.0,
                };
                let first = middle + way * begins(before, after);
                let second = middle + way * begins(after, before);
                stroke(first, other - apart, thin / 2.0);
                stroke(second, other + apart, thin / 2.0);
            }
        }
    };
    arm(right, true, 1.0, up, down);
    arm(left, true, -1.0, up, down);
    arm(down, false, 1.0, left, right);
    arm(up, false, -1.0, left, right);
    parts
}

fn bend(letter: char, cell: CGRect) -> Shape {
    let thin = thin(cell);
    let at = middle(cell, thin);
    let right = snap(cell.origin.x + cell.size.width);
    let bottom = snap(cell.origin.y + cell.size.height);
    let (side, end) = match letter {
        '╭' => (right, bottom),
        '╮' => (snap(cell.origin.x), bottom),
        '╯' => (snap(cell.origin.x), snap(cell.origin.y)),
        _ => (right, snap(cell.origin.y)),
    };
    let points = [CGPoint::new(at.x, end), at, CGPoint::new(side, at.y)];
    Shape::Bend(points, thin)
}

impl Shape {
    /// Draws it in the colour `front`, over a cell that is `back`.
    pub fn draw(&self, context: &CGContext, front: Rgb, back: Rgb) {
        let color = |it: Rgb| {
            let (red, green, blue) = it.parts();
            CGColor::new_srgb(red, green, blue, 1.0)
        };
        match self {
            Self::Parts(parts, strength) => {
                let ink = color(front.mixed(back, *strength));
                CGContext::set_fill_color_with_color(Some(context), Some(&ink));
                for part in parts {
                    CGContext::fill_rect(Some(context), *part);
                }
            }
            Self::Bend([from, corner, to], thick) => {
                let radius = (from.y - corner.y).abs().min((to.x - corner.x).abs());
                let path = CGMutablePath::new();
                // SAFETY: a null matrix means none.
                unsafe {
                    CGMutablePath::move_to_point(Some(&path), std::ptr::null(), from.x, from.y);
                    CGMutablePath::add_arc_to_point(
                        Some(&path),
                        std::ptr::null(),
                        corner.x,
                        corner.y,
                        to.x,
                        to.y,
                        radius,
                    );
                    CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), to.x, to.y);
                }
                let path: &CGPath = &path;
                CGContext::set_stroke_color_with_color(Some(context), Some(&color(front)));
                CGContext::set_line_width(Some(context), *thick);
                CGContext::add_path(Some(context), Some(path));
                CGContext::stroke_path(Some(context));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(column: f64, row: f64) -> CGRect {
        let (width, height) = (8.43, 19.0);
        CGRect::new(
            CGPoint::new(6.0 + column * width, row * height),
            CGSize::new(width, height),
        )
    }

    fn parts(letter: char, cell: CGRect) -> Vec<CGRect> {
        match shape(letter, cell) {
            Some(Shape::Parts(parts, _)) => parts,
            other => panic!("{letter} is {other:?}"),
        }
    }

    /// The outermost edges of all parts: left, top, right, bottom.
    fn edges(letter: char, cell: CGRect) -> [f64; 4] {
        parts(letter, cell).iter().fold(
            [f64::MAX, f64::MAX, f64::MIN, f64::MIN],
            |[left, top, right, bottom], it| {
                [
                    left.min(it.origin.x),
                    top.min(it.origin.y),
                    right.max(it.origin.x + it.size.width),
                    bottom.max(it.origin.y + it.size.height),
                ]
            },
        )
    }

    #[test]
    fn meets_its_neighbours() {
        for column in 0..40 {
            let (here, next) = (
                cell(f64::from(column), 0.0),
                cell(f64::from(column) + 1.0, 0.0),
            );
            for (left, right) in [('█', '█'), ('─', '─'), ('┌', '┐'), ('━', '┫'), ('═', '╬')]
            {
                assert_eq!(edges(left, here)[2], edges(right, next)[0], "{left}{right}");
            }
        }
        for (above, below) in [('█', '█'), ('│', '│'), ('┌', '└'), ('║', '╬'), ('▄', '▀')]
        {
            let (first, second) = (cell(3.0, 1.0), cell(3.0, 2.0));
            assert_eq!(
                edges(above, first)[3],
                edges(below, second)[1],
                "{above}{below}"
            );
        }
        // A round corner goes on where the straight lines beside and below it begin.
        let Some(Shape::Bend([from, corner, to], _)) = shape('╭', cell(0.0, 0.0)) else {
            panic!("no corner")
        };
        let across = parts('─', cell(1.0, 0.0))[0];
        assert_eq!(to.x, edges('─', cell(1.0, 0.0))[0]);
        assert_eq!(corner.y, across.origin.y + across.size.height / 2.0);
        assert_eq!(from.y, edges('│', cell(0.0, 1.0))[1]);
    }

    #[test]
    fn leaves_letters_to_the_font() {
        for letter in ['a', '中', '╱', '┄', '●', ' '] {
            assert_eq!(shape(letter, cell(0.0, 0.0)), None, "{letter}");
        }
        for letter in ('\u{2580}'..='\u{259f}').chain("─┃╔╬╰╴╻".chars()) {
            assert!(shape(letter, cell(0.0, 0.0)).is_some(), "{letter}");
        }
        assert_eq!(parts('▄', cell(0.0, 0.0))[0].origin.y, 9.5);
        assert_eq!(parts('▚', cell(0.0, 0.0)).len(), 2);
    }
}
