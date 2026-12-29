//! Who calls a function and what it calls, as the editor wants them: the call hierarchy.

use std::path::Path;
use std::sync::Arc;

use c_queries::{Call, Callable, Calls, Sure};
use gen_lsp_types::{self as lsp, CallHierarchyItem};

use crate::hover::{MOST_SHOWN, shortened};
use crate::symbols::kind_of;
use crate::text::{Encoding, Text};
use crate::uri;

/// What is needed to give the places of the files.
pub struct Places<'a, F> {
    pub folder: &'a Path,
    pub encoding: Encoding,
    /// The text of a file.
    pub text: F,
}

/// The name that an item was made for. `None` when nothing can call it, such as a file.
pub fn name_of(item: &CallHierarchyItem) -> Option<String> {
    Some(item.data.as_ref()?.as_str()?.to_owned())
}

impl<F: Fn(&str) -> Option<Arc<Text>>> Places<'_, F> {
    /// The functions under the cursor. With several ones, the editor asks which one it is.
    pub fn choice(&self, found: Vec<Callable>) -> Vec<CallHierarchyItem> {
        let is_alone = found.len() == 1;
        let items = found.into_iter().filter_map(|one| {
            let path = (!is_alone).then(|| one.path.clone());
            self.item(one, path)
        });
        items.collect()
    }

    /// A function, with what to know about it.
    fn item(&self, one: Callable, about: Option<String>) -> Option<CallHierarchyItem> {
        let text = (self.text)(&one.path)?;
        let when = one
            .when
            .map(|when| format!("when {}", shortened(&when, MOST_SHOWN)));
        let detail: Vec<String> = about.into_iter().chain(when).collect();
        let is_callable = one.kind.is_some_and(|kind| {
            matches!(
                kind_of(kind),
                lsp::SymbolKind::Function | lsp::SymbolKind::Constant
            )
        });
        Some(CallHierarchyItem {
            kind: one.kind.map_or(lsp::SymbolKind::File, kind_of),
            tags: None,
            detail: (!detail.is_empty()).then(|| detail.join(", ")),
            uri: uri::from_path(&self.folder.join(&one.path)),
            range: text.range(&one.range, self.encoding),
            selection_range: text.range(&one.word, self.encoding),
            data: is_callable.then(|| one.name.clone().into()),
            name: one.name,
        })
    }

    /// The other function of a call, and the places in `text`, the file that contains them.
    pub fn call(&self, call: Call, text: &Text) -> Option<(CallHierarchyItem, Vec<lsp::Range>)> {
        let about = about(&call);
        let places = call.places.iter();
        let places = places.map(|place| text.range(place, self.encoding));
        let places = places.collect();
        Some((self.item(call.other, about)?, places))
    }
}

/// Through what a call goes, and how sure it is. Nothing for the usual one.
pub fn about(call: &Call) -> Option<String> {
    let through = call.through.as_ref().map(|name| format!("through {name}"));
    let doubt = match call.sure {
        _ if call.is_possible => Some("possible".to_owned()),
        Sure::Certain | Sure::Outside => None,
        Sure::DependsOnBuild if call.other.when.is_some() => None,
        Sure::DependsOnBuild => Some("depends on the build".to_owned()),
        Sure::Possible | Sure::CantTell => Some("can't tell".to_owned()),
    };
    let about: Vec<String> = through.into_iter().chain(doubt).collect();
    (!about.is_empty()).then(|| about.join(", "))
}

/// What the list of the callers doesn't show.
#[derive(Clone, Copy, Default)]
pub struct Count {
    pub calls: usize,
    /// Those that can be the ones of something else.
    pub unsure: usize,
    pub addresses: usize,
    /// The calls through the pointers that can have it. They are in the list, apart from the others.
    pub possible: usize,
}

fn times(count: usize, what: &str) -> String {
    let end = if count == 1 { "" } else { "s" };
    format!("{count} {what}{end}")
}

impl Count {
    pub fn doubt(self, name: &str) -> Option<String> {
        let mut said = Vec::new();
        if self.calls == 0 {
            said.push("nothing calls it directly in the project".to_owned());
        }
        if self.unsure > 0 {
            said.push(format!(
                "can't tell for {} of {}",
                self.unsure,
                times(self.calls, "call")
            ));
        }
        if self.addresses > 0 {
            let places = times(self.addresses, "place");
            said.push(match self.possible {
                0 => format!("given or stored at {places}, so it can be called through a pointer"),
                count => format!(
                    "given or stored at {places}, so {} through a pointer can be for it",
                    times(count, "call")
                ),
            });
        }
        (!said.is_empty()).then(|| format!("{name}: {}", said.join(", and ")))
    }
}

/// What the list of the calls doesn't show.
pub fn not_shown(name: &str, calls: &Calls) -> Option<String> {
    const MOST: usize = 5;
    let mut said = Vec::new();
    if calls.through_pointers > 0 {
        let count = times(calls.through_pointers, "call");
        said.push(format!("{count} through a pointer"));
    }
    if !calls.unknown.is_empty() {
        let count = times(calls.unknown.len(), "function");
        let names = calls.unknown.iter().take(MOST).cloned();
        let names: Vec<String> = names.collect();
        let more = if calls.unknown.len() > MOST {
            "..."
        } else {
            ""
        };
        let names = names.join(", ");
        said.push(format!("{count} outside the project ({names}{more})"));
    }
    (!said.is_empty()).then(|| format!("{name}: not in the list: {}", said.join(", and ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_user_has_to_know() {
        let count = |calls, unsure, addresses| {
            let count = Count {
                possible: 0,
                calls,
                unsure,
                addresses,
            };
            count.doubt("run").unwrap_or_default()
        };
        assert_eq!(count(3, 0, 0), "");
        assert_eq!(
            count(0, 0, 0),
            "run: nothing calls it directly in the project"
        );
        assert_eq!(count(1, 1, 0), "run: can't tell for 1 of 1 call");
        assert!(count(0, 0, 2).contains("project, and given or stored at 2 places"));
        let calls = |through_pointers, unknown: &[&str]| {
            let calls = Calls {
                through_pointers,
                unknown: unknown.iter().map(ToString::to_string).collect(),
                list: Vec::new(),
            };
            not_shown("run", &calls).unwrap_or_default()
        };
        assert_eq!(calls(0, &[]), "");
        assert_eq!(
            calls(1, &[]),
            "run: not in the list: 1 call through a pointer"
        );
        assert!(calls(0, &["a", "b"]).ends_with("2 functions outside the project (a, b)"));
        assert!(calls(2, &["a"; 9]).ends_with("(a, a, a, a, a...)"));
    }
}
