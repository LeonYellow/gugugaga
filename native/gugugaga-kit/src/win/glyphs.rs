//! Terminal font metrics for the Windows WebView2 Canvas terminal renderer.

use crate::platform::Size;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Weight {
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone, Debug)]
pub struct Glyphs {
    pub family: String,
    pub size: f64,
    pub spacing: f64,
    pub cell: Size,
    pub baseline: f64,
}

impl Glyphs {
    pub fn new(name: &str, size: f64, spacing: f64) -> Self {
        let size = size.clamp(8.0, 48.0);
        let spacing = spacing.clamp(0.8, 2.5);
        let family = if name.trim().is_empty()
            || name.eq_ignore_ascii_case("Menlo")
            || name.eq_ignore_ascii_case("SF Mono")
        {
            "Cascadia Mono, Consolas, 'Courier New', monospace".to_owned()
        } else {
            format!("'{name}', 'Cascadia Mono', Consolas, monospace")
        };
        // Approximate initial cell dimensions until WebView2 Canvas reports exact `measureText`.
        let width = (size * 0.6).max(4.0);
        let height = (size * 1.35 * spacing).round().max(8.0);
        let baseline = (height * 0.78).round();
        Self {
            family,
            size,
            spacing,
            cell: Size::new(width, height),
            baseline,
        }
    }
}
