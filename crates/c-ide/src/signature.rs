//! The parameters of the function whose arguments are being written.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use c_linker::{FileId, Kind, Place, View};
use c_parser::{Base, Condition, Cursor, CursorKind, FieldOf, OpenCall, Source, Type, UseKind};

use crate::Code;
use crate::definition::shown_condition;
use crate::known::Known;
use crate::text::Text;
use c_linker::types::{FileTypes, Follower, Spot};

/// With more definitions than this, only the first ones are shown.
const MOST_SHOWN: usize = 8;

/// A macro or a type can lead to another one, but rarely further.
const MOST_DEEP: usize = 4;

/// What can be called there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    /// `void push(int a, int b)`, on one line.
    pub label: String,
    /// The offsets of each parameter in it.
    pub parameters: Vec<Range<usize>>,
    /// The one that is being written. `None` when there are too many arguments.
    pub active: Option<usize>,
    pub comment: Option<String>,
    /// When it is there, if it isn't always.
    pub when: Option<String>,
}

/// The functions and the macros that the call around the cursor can reach, the best one first. `text` is what the editor
/// has, even if the project doesn't know it yet. `None` when no call is open.
pub fn signatures(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Vec<Signature>> {
    let around = code.around(path).filter(|around| !around.is_system)?;
    let call = OpenCall::read(text, offset)?;
    let name = String::from_utf8_lossy(&text[call.name.clone()]);
    let caller = Caller {
        code,
        known: Known::new(*code),
        path,
        file: around.file,
        text,
    };
    let mut found = caller.of_call(&name, call.name.start);
    for one in &mut found {
        one.set_active(call.argument);
    }
    // The sides of an `#if` often have the same parameters.
    let mut known: Vec<Signature> = Vec::new();
    for one in found {
        match known.iter_mut().find(|other| other.label == one.label) {
            Some(same) => {
                same.when = same
                    .when
                    .take()
                    .filter(|when| Some(when) == one.when.as_ref());
                same.comment = same.comment.take().or(one.comment);
            }
            None => known.push(one),
        }
    }
    known.truncate(MOST_SHOWN);
    (!known.is_empty()).then_some(known)
}

impl Signature {
    /// `code` is a declaration, and `name` what it declares.
    fn new(code: &str, name: &str, comment: Option<String>, when: Option<String>) -> Self {
        let (label, parameters) = on_one_line(code, name);
        Self {
            label,
            parameters: parameters.unwrap_or_default(),
            active: None,
            comment,
            when,
        }
    }

    fn set_active(&mut self, argument: usize) {
        let last = self.parameters.len().checked_sub(1);
        self.active = last.and_then(|last| {
            let is_variadic = self.label[self.parameters[last].clone()].ends_with("...");
            let is_there = argument <= last || is_variadic;
            is_there.then(|| argument.min(last))
        });
    }
}

struct Caller<'c, 'p, 't> {
    code: &'c Code<'p>,
    known: Known<'p>,
    path: &'t str,
    file: FileId,
    text: &'t [u8],
}

impl Caller<'_, '_, '_> {
    fn of_call(&self, name: &str, start: usize) -> Vec<Signature> {
        let own = Spot::own(self.file);
        let macros = self.code.project.macros();
        let Some(cursor) = Cursor::read(self.text, start, self.path, macros) else {
            return self.of_name(name, own, 0);
        };
        let types = Arc::new(FileTypes::new(cursor.types));
        if let CursorKind::Field(of @ FieldOf::Value(_)) = &cursor.kind {
            return self.of_field(name, &types, of);
        }
        let Some(local) = cursor.locals.iter().find(|one| *one.name == *name) else {
            return self.of_name(name, own, 0);
        };
        let text = Text::new(self.path, self.text);
        let found = local.declared.iter().map(|&at| {
            let kind = types.kinds(at, name).next().cloned();
            self.of_pointer(&text.of_local(at), name, (None, None), kind, own)
        });
        found.collect()
    }

    /// `ops->run(`: the field says which parameters the function has.
    fn of_field(&self, name: &str, types: &Arc<FileTypes>, of: &FieldOf) -> Vec<Signature> {
        let own = Spot::own(self.file);
        let follower = Follower::new(&self.known, Some((own, types.clone())));
        let places = follower.fields(own, name, of).into_iter();
        let found = places.filter_map(|(place, _)| {
            let is_own = place.file == own;
            let (bytes, types) = if is_own {
                (Arc::from(self.text), types.clone())
            } else {
                (self.known.text(place.file)?, self.known.file(place.file)?)
            };
            let text = Text::new(self.known.path(place.file), &bytes);
            let comment = text.comment(&text.around(place.at));
            let when = self.known.condition_at(&place).filter(|_| !is_own);
            let mut fields = types.types.structures.iter().flat_map(|one| &one.fields);
            let kind = fields.find(|field| field.at == place.at);
            let kind = kind.map(|field| field.kind.clone());
            let code = text.of_local(place.at);
            Some(self.of_pointer(&code, name, (comment, when), kind, place.file))
        });
        found.collect()
    }

    /// The parameters of a pointer are in its declaration, or in the one of its type.
    fn of_pointer(
        &self,
        code: &str,
        name: &str,
        (comment, when): (Option<String>, Option<String>),
        kind: Option<Type>,
        file: Spot,
    ) -> Signature {
        let (_, parameters) = on_one_line(code, name);
        let of_type = || self.of_type(&kind?, file, 0);
        let typed = if parameters.is_none() {
            of_type()
        } else {
            None
        };
        match typed {
            Some(typed) => Signature {
                comment: comment.or(typed.comment),
                when,
                ..typed
            },
            None => Signature::new(code, name, comment, when),
        }
    }

    /// `typedef void (*run_t)(int a)`
    fn of_type(&self, kind: &Type, file: Spot, depth: usize) -> Option<Signature> {
        let Base::Name(name) = &kind.base else {
            return None;
        };
        let (spot, place) = self.typedef(&name.name, file)?;
        let project = self.known.project_of(spot);
        let declared = project.declared(place);
        let bytes = self.known.text(spot)?;
        let text = Text::new(self.known.path(spot), &bytes);
        let code = text.of_declaration(project, place);
        if on_one_line(&code, &name.name).1.is_none() && depth < MOST_DEEP {
            let types = self.known.file(spot)?;
            let next = types.kinds(declared.start(), &name.name).next().cloned();
            return self.of_type(&next?, spot, depth + 1);
        }
        let comment = text.comment(&declared.range());
        Some(Signature::new(&code, &name.name, comment, None))
    }

    fn typedef(&self, name: &str, file: Spot) -> Option<(Spot, Place)> {
        let project = self.known.project_of(file);
        let id = project.find_name(name);
        let links = id.map(|id| View::new(project, file.file).links_to(id, UseKind::Type));
        let mut own = links
            .iter()
            .flat_map(|links| &links.list)
            .map(|link| link.place);
        let own = own.find(|&place| project.declared(place).kind == Kind::Typedef);
        let own = own.map(|place| {
            let spot = Spot {
                file: place.file,
                ..file
            };
            (spot, place)
        });
        let of_system = || {
            let is_type = |kind: Kind| kind == Kind::Typedef;
            let found = self.known.in_system(file, name, UseKind::Type, is_type);
            let (place, _) = found.places.first()?;
            Some((in_system(*place), *place))
        };
        own.or_else(of_system)
    }

    /// A function, a macro or a variable that is declared outside the functions.
    fn of_name(&self, name: &str, file: Spot, depth: usize) -> Vec<Signature> {
        let project = self.known.project_of(file);
        let id = project.find_name(name);
        let links = id.map(|id| View::new(project, file.file).links_to(id, UseKind::Call));
        let system = match &links {
            Some(links) => self
                .known
                .beside(file, name, UseKind::Call, links, |_| true),
            None => Some(self.known.in_system(file, name, UseKind::Call, |_| true)),
        };
        let hidden = system.as_ref().map_or(&[][..], |system| &system.hidden);
        let mut own: Vec<(Place, Condition)> = Vec::new();
        if let Some(links) = &links {
            let list = links.list.iter();
            own.extend(list.map(|link| (link.place, link.condition.clone())));
            if own.is_empty() {
                let declared = links.declared.iter();
                own.extend(declared.map(|&place| (place, Condition::Always)));
            }
        }
        own.retain(|(place, _)| !hidden.contains(place));
        let is_known = !own.is_empty() || system.iter().any(|system| !system.places.is_empty());
        if let Some(id) = id.filter(|_| !is_known) {
            // `#undef` can remove the macro at the end of the file.
            let places = project.declared_as(id).iter();
            let places = places.filter(|place| place.file == file.file);
            own.extend(places.map(|&place| (place, Condition::Always)));
        }
        let own = own.into_iter().map(|(place, when)| {
            let spot = Spot {
                file: place.file,
                ..file
            };
            (spot, place, when)
        });
        let system = system.into_iter().flat_map(|system| system.places);
        let system = system.map(|(place, when)| (in_system(place), place, when));
        // The comment is often with the prototype.
        let announced = links.iter().flat_map(|links| &links.declared);
        let announced: Vec<Place> = announced.copied().collect();
        let mut seen = HashSet::new();
        let found = own.chain(system).filter(|(spot, place, _)| {
            let start = self.known.project_of(*spot).declared(*place).start();
            seen.insert((*spot, start))
        });
        let found = found.flat_map(|(spot, place, when)| {
            self.of_place(spot, place, shown_condition(&when), &announced, depth)
        });
        found.collect()
    }

    fn of_place(
        &self,
        file: Spot,
        place: Place,
        when: Option<String>,
        announced: &[Place],
        depth: usize,
    ) -> Vec<Signature> {
        let project = self.known.project_of(file);
        let declared = project.declared(place);
        let name = project.name_of(place);
        let comment_of = |place: Place| {
            let file = Spot {
                file: place.file,
                ..file
            };
            let bytes = self.known.text(file)?;
            let text = Text::new(self.known.path(file), &bytes);
            text.comment(&project.declared(place).range())
        };
        let Some(bytes) = self.known.text(file) else {
            return Vec::new();
        };
        let text = Text::new(self.known.path(file), &bytes);
        let code = text.of_declaration(project, place);
        let comment = comment_of(place);
        match declared.kind {
            Kind::Macro => {
                // `#define s_malloc zmalloc`
                let mut inside = project.file(place.file).uses().iter().filter(|used| {
                    used.is_whole_value() && declared.range().contains(&used.start())
                });
                if let Some(other) = inside.next().filter(|_| depth < MOST_DEEP) {
                    return self.of_name(project.name(other.name()), file, depth + 1);
                }
                let one = Signature::new(&code, name, comment, when);
                let end = one.end();
                // Its value isn't shown.
                vec![Signature {
                    label: one.label[..end].to_owned(),
                    ..one
                }]
            }
            Kind::Function => {
                let mut announced = announced.iter().filter(|_| !file.is_system);
                let comment = comment.or_else(|| announced.find_map(|&other| comment_of(other)));
                vec![Signature::new(&code, name, comment, when)]
            }
            Kind::Variable => {
                let types = self.known.file(file);
                let kind =
                    types.and_then(|types| types.kinds(declared.start(), name).next().cloned());
                vec![self.of_pointer(&code, name, (comment, when), kind, file)]
            }
            _ => Vec::new(),
        }
    }
}

impl Signature {
    /// The end of the parentheses.
    fn end(&self) -> usize {
        let last = self.parameters.last().map_or(0, |last| last.end);
        let close = self.label[last..].find(')');
        close.map_or(self.label.len(), |close| last + close + 1)
    }
}

fn in_system(place: Place) -> Spot {
    Spot {
        is_system: true,
        file: place.file,
    }
}

/// A declaration without its comments and its ends of lines, and the offsets of the parameters of `name`. `None` when no
/// parentheses are after the name.
fn on_one_line(code: &str, name: &str) -> (String, Option<Vec<Range<usize>>>) {
    let source = Source::new(code.as_bytes());
    let mut line = String::new();
    // The offset of each token in the line.
    let mut words: Vec<(Range<usize>, String)> = Vec::new();
    for token in source.tokens() {
        if token.kind.is_significant() {
            let text = String::from_utf8_lossy(&source.text(&token)).into_owned();
            let start = line.len();
            line += &text;
            words.push((start..line.len(), text));
        } else if !line.is_empty() && !line.ends_with(' ') {
            line.push(' ');
        }
    }
    line.truncate(line.trim_end().len());
    let is = |at: usize, text: &str| words.get(at).is_some_and(|(_, word)| word == text);
    // `int (*run)(int a)` and `int (*list[2])(int a)`
    let open = words.iter().enumerate().find_map(|(at, (_, word))| {
        let mut at = (word == name).then_some(at + 1)?;
        while is(at, "[") {
            at += words[at..].iter().position(|(_, word)| word == "]")? + 1;
        }
        at += usize::from(is(at, ")"));
        is(at, "(").then_some(at)
    });
    let parameters = open.map(|open| {
        let mut found = Vec::new();
        let mut depth = 0;
        let mut first = open + 1;
        for at in open..words.len() {
            let is_end = match &*words[at].1 {
                "(" | "[" | "{" => {
                    depth += 1;
                    false
                }
                ")" | "]" | "}" => {
                    depth -= 1;
                    depth == 0
                }
                "," => depth == 1,
                _ => false,
            };
            if is_end {
                if first < at {
                    found.push(words[first].0.start..words[at - 1].0.end);
                }
                first = at + 1;
            }
            if depth == 0 {
                break;
            }
        }
        found.retain(|one| line[one.clone()] != *"void");
        found
    });
    (line, parameters)
}
