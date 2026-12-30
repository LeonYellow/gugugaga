//! Root pane, pointer click modifier state, and text-field key forwarding on Windows.

use std::cell::Cell;
use std::rc::Rc;

use crate::element::{Click, Key};
use crate::platform::{Size, View, Window};
use crate::win::WinWindow;

thread_local! {
    static HELD: Cell<Click> = Cell::new(Click::default());
}

/// Returns modifier/click details from the most recent pointer interaction.
pub fn held() -> Click {
    HELD.get()
}

pub(crate) fn note_click(click: Click) {
    HELD.set(click);
}

/// Clears cached pointer modifiers after a menu or shortcut consumes the gesture.
pub fn let_go() {
    HELD.set(Click::default());
}

/// Forwards a command-modified key (such as Ctrl+Enter or Escape) to the active field/area.
pub fn tell_field(window: &Window, key: Key) -> bool {
    let Some(id) = window.win().focused_node() else {
        return false;
    };
    crate::tree::tell_focused_field(id, key)
}

/// Dispatches a standard editing action to the active Windows surface.
pub fn perform_edit(_window: &Window, name: &str) -> bool {
    crate::win::perform_edit_action(name)
}

/// Root pane attached to a Windows window, backed by [`WinWindow`].
#[derive(Clone)]
pub struct Pane {
    window: Rc<WinWindow>,
}

impl Pane {
    pub fn from_window(window: Rc<WinWindow>) -> Self {
        Self { window }
    }

    pub fn window(&self) -> &Rc<WinWindow> {
        &self.window
    }

    pub fn size(&self) -> Size {
        self.window.size()
    }

    pub fn view(&self) -> View {
        View::from_win(self.window.root_view())
    }

    pub fn on_resize(&self, act: impl Fn(Size) + 'static) {
        self.window.on_resize(act);
    }
}
