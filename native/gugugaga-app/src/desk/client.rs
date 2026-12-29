//! Asks the backend for things the way a page does, and brings its answers back to the desk.

use serde_json::{json, Value};
use std::sync::mpsc::{channel, Sender};
use tao::event_loop::EventLoopProxy;

use super::Desk;
use crate::backend::{Answer, Backend, MAIN};
use crate::UserEvent;

type Then = Box<dyn FnOnce(&mut Desk, Answer) + Send>;

struct Ask {
    channel: String,
    args: Vec<Value>,
    then: Option<Then>,
}

#[derive(Clone)]
pub struct Client(Sender<Ask>);

impl Client {
    /// Requests go out in the order they were made, from a thread that may be kept waiting.
    pub fn new(backend: Backend, proxy: EventLoopProxy<UserEvent>) -> Self {
        let (sender, asks) = channel::<Ask>();
        let work = move || {
            for Ask {
                channel,
                args,
                then,
            } in asks
            {
                let (proxy, name) = (proxy.clone(), channel.clone());
                backend.ask_from(MAIN, &channel, args, move |answer| match then {
                    Some(then) => {
                        let _ = proxy.send_event(UserEvent::Desk(Box::new(move |desk| {
                            then(desk, answer);
                        })));
                    }
                    None => {
                        if let Err(error) = answer {
                            eprintln!("[desk] {name}: {error}");
                        }
                    }
                });
            }
        };
        let started = std::thread::Builder::new()
            .name("desk requests".into())
            .spawn(work);
        if let Err(error) = started {
            eprintln!("[desk] cannot ask for anything: {error}");
        }
        Self(sender)
    }

    pub fn ask(
        &self,
        channel: &str,
        args: Vec<Value>,
        then: impl FnOnce(&mut Desk, Answer) + Send + 'static,
    ) {
        let _ = self.0.send(Ask {
            channel: channel.to_owned(),
            args,
            then: Some(Box::new(then)),
        });
    }

    /// Asks for something whose answer nobody waits for.
    pub fn tell(&self, channel: &str, argument: Value) {
        let _ = self.0.send(Ask {
            channel: channel.to_owned(),
            args: vec![argument],
            then: None,
        });
    }

    /// Calls a method by name. A refusal comes as an error, like that of a request.
    pub fn call(
        &self,
        method: &str,
        params: Value,
        then: impl FnOnce(&mut Desk, Answer) + Send + 'static,
    ) {
        let request = json!({ "method": method, "params": params });
        self.ask("runtime:call", vec![request], move |desk, answer| {
            then(desk, answer.and_then(unwrapped));
        });
    }
}

/// Answers can overtake each other. Of those about the same thing only one that is newer than what is
/// known already still counts.
#[derive(Default)]
pub struct Order {
    asked: u64,
    known: u64,
}

impl Order {
    fn ask(&mut self) -> u64 {
        self.asked += 1;
        self.asked
    }

    fn is_news(&mut self, asked: u64) -> bool {
        let is_news = asked > self.known;
        self.known = self.known.max(asked);
        is_news
    }
}

impl Desk {
    /// Asks for `what`, which is asked for whenever it may have changed.
    pub(super) fn ask_anew(
        &mut self,
        what: String,
        channel: &str,
        request: Value,
        then: impl FnOnce(&mut Self, Answer) + Send + 'static,
    ) {
        let asked = self.orders.entry(what.clone()).or_default().ask();
        self.client
            .ask(channel, vec![request], move |desk, answer| {
                if desk.orders.entry(what).or_default().is_news(asked) {
                    then(desk, answer);
                }
            });
    }

    /// The same for a method.
    pub(super) fn call_anew(
        &mut self,
        what: String,
        method: &str,
        params: Value,
        then: impl FnOnce(&mut Self, Answer) + Send + 'static,
    ) {
        let request = json!({ "method": method, "params": params });
        self.ask_anew(what, "runtime:call", request, move |desk, answer| {
            then(desk, answer.and_then(unwrapped));
        });
    }
}

/// Methods answer with an envelope that says whether they were carried out.
fn unwrapped(mut reply: Value) -> Answer {
    if reply["ok"] == true {
        Ok(reply["result"].take())
    } else {
        Err(reply["error"]["message"]
            .as_str()
            .unwrap_or("It did not work")
            .to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_not_go_back_to_older_answers() {
        let mut order = Order::default();
        let [first, second, third] = [(); 3].map(|()| order.ask());
        assert!(order.is_news(second));
        assert!(!order.is_news(first));
        assert!(order.is_news(third));
        assert!(!order.is_news(second));
    }

    #[test]
    fn opens_envelopes() {
        assert_eq!(
            unwrapped(json!({ "ok": true, "result": [1] })),
            Ok(json!([1]))
        );
        let refusal = json!({ "ok": false, "error": { "code": "x", "message": "no" } });
        assert_eq!(unwrapped(refusal), Err("no".into()));
    }
}
