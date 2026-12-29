//! Fixed answers for parts of the app that hold nothing until they are set up: no SSH hosts, no
//! Jira site, no paired phone. A part that gains a module of its own leaves `answers.json`.

use serde_json::{Map, Value};

use super::{wire, Call, Reply};

pub struct Answers(Map<String, Value>);

impl Answers {
    pub fn load() -> Self {
        Self(serde_json::from_str(include_str!("defaults/answers.json")).unwrap_or_default())
    }

    pub fn answer(&self, call: &Call) -> Option<Reply> {
        Reply::ok(match self.0.get(&call.channel)? {
            Value::Null => wire::undefined(),
            value => value.clone(),
        })
    }

    /// The result a runtime method has when there is nothing to report.
    pub fn runtime(&self, method: &str) -> Option<&Value> {
        self.0.get(&format!("runtime:call/{method}"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn answers_are_valid() {
        assert!(super::Answers::load().0.len() > 50);
    }
}
