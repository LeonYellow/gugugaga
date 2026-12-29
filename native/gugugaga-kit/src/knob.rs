//! Where the knob of a scroll bar is, for a view that counts lines and not points.

/// The bar at the edge of a view, and how high its knob is at least.
pub const BAR: f64 = 12.0;
const LEAST: f64 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Knob {
    pub y: f64,
    pub height: f64,
}

/// `below` lines lie under what is seen, and `past` could; `rows` are seen in a view as high as
/// `room`. None when there is nothing to scroll to.
pub fn knob(below: usize, past: usize, rows: usize, room: f64) -> Option<Knob> {
    if past == 0 || room <= LEAST {
        return None;
    }
    let height = (room * rows as f64 / (past + rows) as f64).clamp(LEAST, room);
    let share = 1.0 - below.min(past) as f64 / past as f64;
    Some(Knob {
        y: (room - height) * share,
        height,
    })
}

/// How many lines lie below when the knob begins at `y`.
pub fn below(y: f64, knob: Knob, past: usize, room: f64) -> usize {
    let way = room - knob.height;
    if way <= 0.0 {
        return 0;
    }
    ((1.0 - (y / way).clamp(0.0, 1.0)) * past as f64).round() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leads_there_and_back() {
        assert_eq!(knob(0, 0, 40, 600.0), None);
        let end = knob(0, 40, 40, 600.0).unwrap();
        assert_eq!((end.y, end.height), (300.0, 300.0));
        let top = knob(40, 40, 40, 600.0).unwrap();
        assert_eq!(top.y, 0.0);
        // It can always be grabbed, and still reaches both ends.
        let long = knob(100_000, 100_000, 40, 600.0).unwrap();
        assert_eq!((long.y, long.height), (0.0, LEAST));
        for wanted in [0, 1, 777, 5000] {
            let at = knob(wanted, 5000, 40, 60_000.0).unwrap();
            assert_eq!(below(at.y, at, 5000, 60_000.0), wanted);
        }
        assert_eq!(below(-50.0, end, 40, 600.0), 40);
        assert_eq!(below(900.0, end, 40, 600.0), 0);
    }
}
