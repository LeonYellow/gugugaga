//! How large everything is shown. Views are laid out in units of their own, of which more or fewer fit
//! into the window, and the host draws them anew at that size.

#[cfg(target_os = "macos")]
use objc2_app_kit::NSView;
#[cfg(target_os = "macos")]
use objc2_foundation::NSSize;
use std::cell::Cell;

thread_local! {
    /// How many dots of the screen there are to one of these units.
    static DOTS: Cell<f64> = const { Cell::new(2.0) };
}

/// Shows what is in a view `by` times as large, and says how much room it has then.
#[cfg(target_os = "macos")]
pub fn show(view: &NSView, by: f64) -> NSSize {
    let whole = view.frame().size;
    let room = NSSize::new(whole.width / by, whole.height / by);
    let is = view.bounds().size;
    if (is.width - room.width).abs() > 0.001 || (is.height - room.height).abs() > 0.001 {
        view.setBoundsSize(room);
    }
    DOTS.set(by * view.window().map_or(2.0, |it| it.backingScaleFactor()));
    room
}

#[cfg(not(target_os = "macos"))]
pub fn set_dots(dots: f64) {
    DOTS.set(dots.max(0.5));
}

/// How large a dot is, or none while whole units fall on whole dots anyway.
pub fn dot() -> Option<f64> {
    let dots = DOTS.get();
    ((dots - dots.round()).abs() > 1e-6).then_some(1.0 / dots)
}

/// The closest edge of a dot. What lies between two of them would be blurred.
pub fn pixel(at: f64) -> f64 {
    let dots = DOTS.get();
    (at * dots).round() / dots
}

/// The same for what is laid out in whole units, and stays there as long as those are as good.
pub fn edge(at: f64) -> f64 {
    dot().map_or(at, |dot| (at / dot).round() * dot)
}

/// The next edge of a dot, or the next whole unit where those are the same.
pub fn next(size: f64) -> f64 {
    let step = dot().unwrap_or(1.0);
    (size / step - 1e-6).ceil() * step
}

/// The closest of these.
pub fn near(size: f64) -> f64 {
    let step = dot().unwrap_or(1.0);
    (size / step).round() * step
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_on_dots() {
        assert_eq!((edge(3.3), next(3.3), near(3.3)), (3.3, 4.0, 3.0));
        assert_eq!((pixel(3.3), pixel(3.2)), (3.5, 3.0));
        // 120 % on a screen with two dots to a point.
        DOTS.set(2.4);
        let dot = 1.0 / 2.4;
        for at in [0.0, 1.0, 13.7, 36.0, 1234.5] {
            for (it, most) in [
                (edge(at), dot / 2.0),
                (near(at), dot / 2.0),
                (next(at), dot),
            ] {
                assert!(((it / dot) - (it / dot).round()).abs() < 1e-6, "{at}");
                assert!((it - at).abs() <= most + 1e-6, "{at}");
            }
            assert!(next(at) >= at - 1e-6);
        }
        // What is on one already stays there.
        assert!((next(edge(36.0)) - edge(36.0)).abs() < 1e-9);
        DOTS.set(2.0);
    }
}
