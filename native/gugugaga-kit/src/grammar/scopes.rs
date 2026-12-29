//! What parts of a text are called, each within another. A few numbers stand for all of them.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

/// The name of a part, and of all it is in. Nothing has no name.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Scope(u32);

#[derive(Default)]
struct Shelf {
    names: HashMap<Arc<str>, u32>,
    texts: Vec<Arc<str>>,
    /// What each is in, and its own name. The first is nothing.
    all: Vec<(u32, u32)>,
    known: HashMap<(u32, u32), u32>,
}

fn shelf() -> &'static RwLock<Shelf> {
    static SHELF: OnceLock<RwLock<Shelf>> = OnceLock::new();
    SHELF.get_or_init(|| {
        RwLock::new(Shelf {
            all: vec![(0, 0)],
            ..Shelf::default()
        })
    })
}

impl Shelf {
    fn find(&self, within: u32, name: &str) -> Option<u32> {
        let name = self.names.get(name)?;
        self.known.get(&(within, *name)).copied()
    }

    fn add(&mut self, within: u32, name: &str) -> u32 {
        let name = self.names.get(name).copied().unwrap_or_else(|| {
            let text: Arc<str> = name.into();
            self.texts.push(Arc::clone(&text));
            let own = self.texts.len() as u32 - 1;
            self.names.insert(text, own);
            own
        });
        *self.known.entry((within, name)).or_insert_with(|| {
            self.all.push((within, name));
            self.all.len() as u32 - 1
        })
    }
}

impl Scope {
    /// Something within this. Several names, with gaps between them, are within each other.
    pub fn with(self, names: &str) -> Self {
        let names = names.split(' ').filter(|it| !it.is_empty());
        names.fold(self, |within, name| {
            let known = shelf().read().unwrap_or_else(PoisonError::into_inner);
            if let Some(found) = known.find(within.0, name) {
                return Self(found);
            }
            drop(known);
            let mut known = shelf().write().unwrap_or_else(PoisonError::into_inner);
            Self(known.add(within.0, name))
        })
    }

    /// Its own name, and what it is in.
    pub fn split(self) -> Option<(Self, Arc<str>)> {
        let known = shelf().read().unwrap_or_else(PoisonError::into_inner);
        let (within, name) = *known.all.get(self.0 as usize).filter(|_| self.0 > 0)?;
        Some((Self(within), Arc::clone(&known.texts[name as usize])))
    }

    /// All names, the outermost first.
    pub fn path(self) -> Vec<Arc<str>> {
        let mut all = Vec::new();
        let mut next = self;
        while let Some((within, name)) = next.split() {
            all.push(name);
            next = within;
        }
        all.reverse();
        all
    }
}

impl std::fmt::Debug for Scope {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.path().join(" "))
    }
}
