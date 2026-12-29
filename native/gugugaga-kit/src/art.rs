//! Pictures given as a file's content, made ready once for all who show them: a list of files has the
//! same few over and over.

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::NSImage;
use objc2_foundation::NSData;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// Those nobody has any more are let go of when there are this many.
const MANY: usize = 64;

type Content = Vec<u8>;
type Made = (Weak<Content>, Option<Retained<NSImage>>);

thread_local! {
    static READY: RefCell<HashMap<(*const Content, bool), Made>> = RefCell::default();
}

/// A plain one takes the colour it is given.
pub fn ready(art: &Rc<Content>, plain: bool) -> Option<Retained<NSImage>> {
    READY.with_borrow_mut(|all| {
        let key = (Rc::as_ptr(art), plain);
        // Another one can be where one was that is gone.
        if let Some((_, made)) = all.get(&key).filter(|it| it.0.strong_count() > 0) {
            return made.clone();
        }
        if all.len() >= MANY {
            all.retain(|_, it| it.0.strong_count() > 0);
        }
        let made = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(art));
        if let Some(made) = &made {
            made.setTemplate(plain);
        }
        all.insert(key, (Rc::downgrade(art), made.clone()));
        made
    })
}
