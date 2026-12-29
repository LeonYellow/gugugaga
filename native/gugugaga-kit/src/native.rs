//! Views too heavy to be described anew each time: a terminal, an editor, a web page. Their owner
//! keeps them, and the page only says where they go.

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::tree::Tree;

pub trait Native {
    /// The view, always the same one. It is moved, never copied, when its place changes.
    fn view(&self) -> Retained<NSView>;
    /// What it shows, as text for tests.
    fn describe(&self) -> String {
        String::new()
    }
    /// It now shows on the screen, or no longer does.
    fn shown(&self, _shown: bool) {}
    /// The parts of a page that lie in it.
    fn trees(&self, _hear: &mut dyn FnMut(&Tree)) {}
    /// Takes the keyboard.
    fn focus(&self) {
        let view = self.view();
        if let Some(window) = view.window() {
            window.makeFirstResponder(Some(&view));
        }
    }
}
