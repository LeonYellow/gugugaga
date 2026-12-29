//! How a page's native callbacks reach the backend, and how its decisions come back.

use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::backend::Backend;

/// Decisions WebKit is waiting for. It raises an exception when one is dropped without an answer, so
/// a page that closes gives its own their defaults.
#[derive(Default)]
pub struct Answers {
    next: Cell<u64>,
    waiting: RefCell<HashMap<u64, Waiting>>,
}

struct Waiting {
    guest: u32,
    default: Value,
    then: Box<dyn FnOnce(&Value)>,
}

impl Answers {
    fn wait(&self, guest: u32, default: Value, then: impl FnOnce(&Value) + 'static) -> u64 {
        let id = self.next.get() + 1;
        self.next.set(id);
        let then = Box::new(then);
        self.waiting.borrow_mut().insert(
            id,
            Waiting {
                guest,
                default,
                then,
            },
        );
        id
    }

    pub fn answer(&self, id: u64, value: &Value) {
        // The entry is out of the map before it runs, since it may ask again.
        let waiting = self.waiting.borrow_mut().remove(&id);
        if let Some(waiting) = waiting {
            (waiting.then)(value);
        }
    }

    pub fn close(&self, guest: u32) {
        let own: Vec<u64> = self
            .waiting
            .borrow()
            .iter()
            .filter(|(_, waiting)| waiting.guest == guest)
            .map(|(id, _)| *id)
            .collect();
        for id in own {
            let waiting = self.waiting.borrow_mut().remove(&id);
            if let Some(waiting) = waiting {
                (waiting.then)(&waiting.default);
            }
        }
    }
}

#[derive(Clone)]
pub struct Reporter {
    backend: Backend,
    answers: Rc<Answers>,
    guest: u32,
}

impl Reporter {
    pub fn new(backend: Backend, answers: Rc<Answers>, guest: u32) -> Self {
        Self {
            backend,
            answers,
            guest,
        }
    }

    pub fn tell(&self, name: &str, value: Value) {
        self.backend
            .event(&json!({ "ev": "guest", "guest": self.guest, "name": name, "value": value }));
    }

    /// `then` runs on the main thread with the backend's answer, or with `default` if the page closes.
    pub fn ask(
        &self,
        name: &str,
        value: Value,
        default: Value,
        then: impl FnOnce(&Value) + 'static,
    ) {
        let answer = self.answers.wait(self.guest, default, then);
        self.backend.event(&json!({
            "ev": "guest",
            "guest": self.guest,
            "name": name,
            "value": value,
            "answer": answer,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closing_page_answers_what_it_left_open() {
        let answers = Answers::default();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let hear = |name: &'static str| {
            let heard = heard.clone();
            move |value: &Value| heard.borrow_mut().push((name, value.clone()))
        };
        let answered = answers.wait(1, json!(false), hear("answered"));
        answers.wait(1, json!(false), hear("left open"));
        answers.wait(2, json!(false), hear("other page"));
        answers.answer(answered, &json!(true));
        answers.answer(answered, &json!(false));
        answers.close(1);
        assert_eq!(
            *heard.borrow(),
            [("answered", json!(true)), ("left open", json!(false))]
        );
    }
}
