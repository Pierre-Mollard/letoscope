//! The value of a variable or of a property, for all the configurations.
//!
//! Each command that changes it adds a layer, with its condition. The layers are only put together when something
//! reads the value, and only those that matter there: `if(A) set(X a) use(${X}) endif()` only looks at the last
//! one, even when a hundred other `if` also give a value to `X`.

use super::value::replaced;
use crate::conditions::{Conditions, When};
use crate::text::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Set,
    Unset,
    /// Values after the others.
    AddList,
    /// A text just after the other one.
    AddText,
    /// Values before the others.
    Start,
}

#[derive(Clone, Debug)]
struct Layer {
    when: When,
    change: Change,
    value: Text,
}

impl Layer {
    /// Whether what is under it isn't there any more.
    fn hides(&self) -> bool {
        matches!(self.change, Change::Set | Change::Unset)
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Variable {
    layers: Vec<Layer>,
    /// The first layers, already put together, and how many there are.
    known: Option<(usize, Text)>,
}

/// The layers that are read.
#[derive(Clone, Copy, Debug)]
pub(super) struct Needed {
    start: usize,
    is_known: bool,
    /// Where the value comes from what is under this variable.
    pub left: When,
}

impl Variable {
    pub fn new(value: Text) -> Self {
        let mut found = Self::default();
        found.set(value, When::ALWAYS);
        found
    }

    pub fn set(&mut self, value: Text, now: When) {
        self.replace(Change::Set, value, now);
    }

    pub fn unset(&mut self, now: When) {
        self.replace(Change::Unset, Text::default(), now);
    }

    fn replace(&mut self, change: Change, value: Text, now: When) {
        if now == When::NEVER {
            return;
        }
        if now == When::ALWAYS {
            self.layers.clear();
        }
        while self.layers.last().is_some_and(|last| last.when == now) {
            self.layers.pop();
        }
        self.push(change, value, now);
    }

    fn push(&mut self, change: Change, value: Text, when: When) {
        if self
            .known
            .as_ref()
            .is_some_and(|(count, _)| *count > self.layers.len())
        {
            self.known = None;
        }
        self.layers.push(Layer {
            when,
            change,
            value,
        });
    }

    /// Adds some values at the end.
    pub fn add(&mut self, value: Text, now: When) {
        self.extend(Change::AddList, value, now);
    }

    /// Adds a text at the end.
    pub fn add_text(&mut self, value: Text, now: When) {
        self.extend(Change::AddText, value, now);
    }

    fn extend(&mut self, change: Change, value: Text, now: When) {
        if now == When::NEVER {
            return;
        }
        // Several in a row for the same configurations.
        let count = self.layers.len();
        if let Some(last) = self.layers.last_mut()
            && last.when == now
            && (last.change == change || last.change == Change::Set)
        {
            if change == Change::AddList {
                last.value.push(When::ALWAYS, " ");
            }
            last.value.append(value);
            if self
                .known
                .as_ref()
                .is_some_and(|(known, _)| *known == count)
            {
                self.known = None;
            }
            return;
        }
        self.push(change, value, now);
    }

    /// Adds some values before the others.
    pub fn start(&mut self, value: Text, now: When) {
        if now != When::NEVER {
            self.push(Change::Start, value, now);
        }
    }

    /// The layers that say what the value is in some configurations.
    pub fn needed(&self, conditions: &mut Conditions, now: When) -> Needed {
        let mut found = Needed {
            start: self.layers.len(),
            is_known: false,
            left: now,
        };
        while found.left != When::NEVER {
            if self
                .known
                .as_ref()
                .is_some_and(|(count, _)| *count == found.start)
            {
                found.is_known = true;
                found.left = When::NEVER;
                break;
            }
            if found.start == 0 {
                break;
            }
            found.start -= 1;
            let layer = &self.layers[found.start];
            if layer.hides() {
                found.left = conditions.without(found.left, layer.when);
            }
        }
        found
    }

    /// Puts these layers together, over what is under this variable.
    pub fn read(
        &mut self,
        conditions: &mut Conditions,
        needed: Needed,
        now: When,
        under: Text,
    ) -> Text {
        let is_whole = now == When::ALWAYS || needed.is_known;
        let mut value = under;
        let mut layers = self.layers[needed.start..].iter();
        if needed.is_known {
            value = self
                .known
                .as_ref()
                .map(|(_, text)| text.clone())
                .unwrap_or_default();
        } else if needed.left == When::NEVER
            && value.pieces.is_empty()
            && let Some(first) = layers.next()
        {
            // The first one is everywhere where the value is read.
            value = match is_whole && first.when != When::ALWAYS {
                true => first.value.clone().when(conditions, first.when),
                false => first.value.clone(),
            };
        }
        for layer in layers {
            if !is_whole && conditions.are_never_both(layer.when, now) {
                continue;
            }
            let new = layer.value.clone();
            value = match layer.change {
                Change::Set => replaced(conditions, value, new, layer.when),
                Change::Unset => {
                    let not = conditions.not(layer.when);
                    value.when(conditions, not)
                }
                Change::AddList | Change::AddText => {
                    if layer.change == Change::AddList {
                        value.push(When::ALWAYS, " ");
                    }
                    value.append(new.when(conditions, layer.when));
                    value
                }
                Change::Start => {
                    let mut new = new.when(conditions, layer.when);
                    new.push(When::ALWAYS, " ");
                    new.append(value);
                    new
                }
            };
        }
        if is_whole {
            self.known = Some((self.layers.len(), value.clone()));
        }
        value
    }

    /// When a command gives it a value, and where nothing here says it.
    pub fn defined(&self, conditions: &mut Conditions, now: When) -> (When, When) {
        let (mut found, mut left) = (When::NEVER, now);
        for layer in self.layers.iter().rev() {
            if left == When::NEVER {
                break;
            }
            if layer.change != Change::Unset {
                let here = conditions.and(left, layer.when);
                found = conditions.or(found, here);
            }
            left = conditions.without(left, layer.when);
        }
        (found, left)
    }

    /// The value of something that has nothing under it.
    pub fn alone(&mut self, conditions: &mut Conditions, now: When) -> Text {
        let needed = self.needed(conditions, now);
        self.read(conditions, needed, now, Text::default())
    }
}
