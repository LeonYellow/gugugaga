//! How panes share a tab, and how tab groups share a window: a binary tree of splits.

use serde_json::{json, Value};

/// Closer to an even split than this counts as even.
const EVEN: f64 = 0.005;

#[derive(Clone, Debug, PartialEq)]
pub enum Tree {
    Leaf(String),
    Split {
        direction: String,
        first: Box<Tree>,
        second: Box<Tree>,
        /// The first side's share, when it is not half.
        ratio: Option<f64>,
    },
}

impl Tree {
    pub fn leaf(id: impl Into<String>) -> Self {
        Self::Leaf(id.into())
    }

    pub fn split(direction: &str, first: Self, second: Self, ratio: Option<f64>) -> Self {
        Self::Split {
            direction: direction.into(),
            first: Box::new(first),
            second: Box::new(second),
            ratio,
        }
    }

    /// `key` names the leaf's id: `leafId` for panes, `groupId` for tab groups.
    pub fn read(value: &Value, key: &str) -> Option<Self> {
        if value["type"] == "leaf" {
            return Some(Self::Leaf(value[key].as_str()?.to_owned()));
        }
        Some(Self::split(
            value["direction"].as_str()?,
            Self::read(&value["first"], key)?,
            Self::read(&value["second"], key)?,
            value["ratio"].as_f64(),
        ))
    }

    pub fn write(&self, key: &str) -> Value {
        match self {
            Self::Leaf(id) => json!({ "type": "leaf", key: id }),
            Self::Split {
                direction,
                first,
                second,
                ratio,
            } => {
                let mut split = json!({
                    "type": "split",
                    "direction": direction,
                    "first": first.write(key),
                    "second": second.write(key),
                });
                if let Some(ratio) = ratio {
                    split["ratio"] = json!(ratio);
                }
                split
            }
        }
    }

    pub fn leaves(&self) -> Vec<&str> {
        match self {
            Self::Leaf(id) => vec![id],
            Self::Split { first, second, .. } => {
                let mut all = first.leaves();
                all.extend(second.leaves());
                all
            }
        }
    }

    pub fn has(&self, id: &str) -> bool {
        self.leaves().contains(&id)
    }

    /// Atomically swaps two leaf IDs inside the split tree without removing or emptying groups.
    pub fn swap_leaves(&mut self, a: &str, b: &str) {
        match self {
            Self::Leaf(id) => {
                if id == a {
                    *id = b.to_owned();
                } else if id == b {
                    *id = a.to_owned();
                }
            }
            Self::Split { first, second, .. } => {
                first.swap_leaves(a, b);
                second.swap_leaves(a, b);
            }
        }
    }

    fn first_leaf(&self) -> &str {
        match self {
            Self::Leaf(id) => id,
            Self::Split { first, .. } => first.first_leaf(),
        }
    }

    pub fn without(self, id: &str) -> Option<Self> {
        match self {
            Self::Leaf(leaf) => (leaf != id).then_some(Self::Leaf(leaf)),
            Self::Split {
                direction,
                first,
                second,
                ratio,
            } => match (first.without(id), second.without(id)) {
                (Some(first), Some(second)) => Some(Self::split(&direction, first, second, ratio)),
                (first, second) => first.or(second),
            },
        }
    }

    /// Puts `new` next to the branch that holds both `from` and `to`, or to the one leaf they name.
    pub fn insert_beside(
        self,
        (from, to): (&str, &str),
        new: &str,
        (direction, before): (&str, bool),
        ratio: Option<f64>,
    ) -> Self {
        let here = |node: Self| {
            let (first, second) = if before {
                (Self::leaf(new), node)
            } else {
                (node, Self::leaf(new))
            };
            Self::split(direction, first, second, ratio)
        };
        if !self.has(from) || !self.has(to) {
            return self;
        }
        match self {
            Self::Leaf(_) => here(self),
            Self::Split {
                direction: own,
                first,
                second,
                ratio: share,
            } => {
                let side = (direction, before);
                if first.has(from) && first.has(to) {
                    let first = first.insert_beside((from, to), new, side, ratio);
                    Self::split(&own, first, *second, share)
                } else if second.has(from) && second.has(to) {
                    let second = second.insert_beside((from, to), new, side, ratio);
                    Self::split(&own, *first, second, share)
                } else {
                    here(Self::Split {
                        direction: own,
                        first,
                        second,
                        ratio: share,
                    })
                }
            }
        }
    }

    pub fn same_shape(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Leaf(a), Self::Leaf(b)) => a == b,
            (
                Self::Split {
                    direction: a,
                    first: a1,
                    second: a2,
                    ..
                },
                Self::Split {
                    direction: b,
                    first: b1,
                    second: b2,
                    ..
                },
            ) => a == b && a1.same_shape(b1) && a2.same_shape(b2),
            _ => false,
        }
    }

    /// Sets one divider. False when `path` no longer leads to the split that was dragged.
    pub fn set_ratio(&mut self, intent: &Value, panes: bool) -> bool {
        let mut node = self;
        let path = intent["path"].as_str().unwrap_or_default();
        for side in path.split('.').filter(|side| !side.is_empty()) {
            let Self::Split { first, second, .. } = node else {
                return false;
            };
            node = match side {
                "first" => first,
                "second" => second,
                _ => return false,
            };
        }
        let Self::Split {
            direction,
            first,
            second,
            ratio,
        } = node
        else {
            return false;
        };
        let meant = &intent["split"];
        let is_meant = meant.is_null()
            || (meant["direction"] == direction.as_str()
                && meant["first"] == first.first_leaf()
                && meant["second"] == second.first_leaf());
        let drawn = &intent["drawn"];
        let is_drawn = drawn.is_null()
            || (first.has(drawn["first"].as_str().unwrap_or_default())
                && second.has(drawn["second"].as_str().unwrap_or_default()));
        let Some(share) = intent["ratio"].as_f64().filter(|_| is_meant && is_drawn) else {
            return false;
        };
        // An even split of panes is saved as none.
        *ratio = (!panes || (share - 0.5).abs() > EVEN).then_some(share);
        true
    }

    /// Panes in a row get equal shares, so three side by side become thirds.
    pub fn equalize(&mut self) {
        fn weight(node: &Tree, along: &str) -> f64 {
            match node {
                Tree::Split {
                    direction,
                    first,
                    second,
                    ..
                } if direction == along => weight(first, along) + weight(second, along),
                _ => 1.0,
            }
        }
        if let Self::Split {
            direction,
            first,
            second,
            ratio,
        } = self
        {
            let (one, two) = (weight(first, direction), weight(second, direction));
            let share = one / (one + two);
            *ratio = ((share - 0.5).abs() > EVEN).then_some((share * 1000.0).round() / 1000.0);
            first.equalize();
            second.equalize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> Tree {
        Tree::leaf("a")
            .insert_beside(("a", "a"), "b", ("vertical", false), None)
            .insert_beside(("b", "b"), "c", ("vertical", false), None)
    }

    #[test]
    fn inserts_and_removes() {
        assert_eq!(row().leaves(), ["a", "b", "c"]);
        assert_eq!(row().without("b").unwrap().leaves(), ["a", "c"]);
        assert_eq!(Tree::leaf("a").without("a"), None);
        let beside_both = row().insert_beside(("b", "c"), "d", ("horizontal", true), Some(0.3));
        assert_eq!(beside_both.leaves(), ["a", "d", "b", "c"]);
    }

    #[test]
    fn equal_shares_in_a_row() {
        let mut tree = row();
        tree.equalize();
        let Tree::Split { ratio, .. } = &tree else {
            panic!("not a split");
        };
        assert_eq!(*ratio, Some(0.333));
        assert_eq!(Tree::read(&tree.write("leafId"), "leafId"), Some(tree));
    }

    #[test]
    fn moves_only_the_divider_that_was_meant() {
        let mut tree = row();
        let split = json!({ "direction": "vertical", "first": "b", "second": "c" });
        assert!(tree.set_ratio(
            &json!({ "path": "second", "ratio": 0.7, "split": split }),
            true
        ));
        assert!(!tree.set_ratio(&json!({ "path": "", "ratio": 0.7, "split": split }), true));
        assert!(!tree.set_ratio(&json!({ "path": "first", "ratio": 0.7 }), true));
    }
}
