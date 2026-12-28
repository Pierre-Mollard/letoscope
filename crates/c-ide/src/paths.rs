//! How the program arrives at a function: the calls from its start down to there.
//!
//! The search goes up, from the function to those that call it, level by level. When nothing calls one of them by its name, it goes on
//! through the pointers that can have it.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use c_linker::{Kind, Place, Targets, View};
use c_parser::{OpenCall, UseKind};

use crate::Code;
use crate::calls::{Address, Callable, callable, callables};
use crate::pointers::PointerSearch;

/// How many callers of the function have their own path.
const MOST_PATHS: usize = 6;

/// How many functions are looked at. A function that everybody calls would lead to nearly all of them.
const MOST_FUNCTIONS: usize = 4000;

/// How many functions are followed through pointers: each one is a search in the whole project.
const MOST_POINTERS: usize = 16;

/// The most places that say how a function is given or stored.
const MOST_ADDRESSES: usize = 60;

/// A call through a pointer is only possible: a way with only sure calls can be this much longer.
const COST_OF_POINTER: usize = 3;

/// Does several things at the same time. `None` when nobody waits for the answer any more.
pub trait Threads {
    fn all<T: Send>(&self, count: usize, ask: &(dyn Fn(usize) -> T + Sync)) -> Option<Vec<T>>;
}

/// How the program arrives at a function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Paths {
    pub name: String,
    /// Each one through another caller. The best one first.
    pub list: Vec<Path>,
    /// How many callers are not followed.
    pub left: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    /// From the start, to the function that calls the one that was asked.
    pub steps: Vec<PathStep>,
    /// Where the first function is given or stored, when nothing is found that calls it: `module_init(start)`.
    pub given: Vec<(String, Range<usize>)>,
    /// The search stopped before the start of the program.
    pub is_cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathStep {
    pub function: Callable,
    /// Where it calls the next one, in its file.
    pub word: Range<usize>,
    /// For a call through a pointer: `file_operations.read`.
    pub through: Option<Arc<str>>,
}

/// A call, from the function that is called.
#[derive(Clone, Debug)]
struct Caller {
    function: Place,
    word: Range<usize>,
    through: Option<Arc<str>>,
}

/// What is known of a function.
#[derive(Debug, Default)]
struct Known {
    callers: Vec<Caller>,
    addresses: Vec<Address>,
    /// Its callers through pointers were looked for.
    is_followed: bool,
}

struct PathSearch<'c, 'p, T> {
    code: &'c Code<'p>,
    threads: &'c T,
    known: HashMap<Place, Known>,
    /// How many functions were followed through pointers.
    followed: usize,
    is_cut: bool,
}

fn is_value(kind: UseKind) -> bool {
    matches!(kind, UseKind::Value | UseKind::ValueOrType)
}

/// The start of a program. The files of the tests have their own ones.
fn is_main(name: &str) -> bool {
    matches!(
        name,
        "main" | "wmain" | "WinMain" | "wWinMain" | "start_kernel" | "app_main" | "_start"
    )
}

/// `SYSCALL_DEFINE3(read, ...)` of Linux makes `__do_sys_read`, or `__arm64_sys_yield`.
fn is_system_call(name: &str) -> bool {
    name.starts_with("__") && name.contains("_sys_")
}

fn is_test(path: &str) -> bool {
    path.split('/').any(|part| {
        let part = part.split('.').next().unwrap_or(part);
        matches!(
            part,
            "t" | "test" | "tests" | "testing" | "example" | "examples" | "samples" | "fuzz"
        ) || part.starts_with("test_")
            || part.starts_with("test-")
            || part.ends_with("_test")
    })
}

/// How the program arrives at the function whose name is at this offset. `None` when it isn't a function nor a macro, or when the
/// answer isn't needed any more.
pub fn paths(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
    threads: &impl Threads,
) -> Option<Paths> {
    let found = callables(code, path, text, offset)?;
    let name = found.first()?.name.clone();
    let own: Vec<Place> = found.iter().filter_map(|one| place_of(code, one)).collect();
    let mut search = PathSearch {
        code,
        threads,
        known: HashMap::new(),
        followed: 0,
        is_cut: false,
    };
    search.expand(own.clone())?;
    search.follow(&own)?;
    let mut first: Vec<(Place, Caller)> = Vec::new();
    let mut seen = HashSet::new();
    for &place in &own {
        let callers = search.known.get(&place).map(|known| &known.callers);
        let callers = callers.into_iter().flatten();
        let callers =
            callers.filter(|one| !own.contains(&one.function) && seen.insert(one.function));
        first.extend(callers.map(|one| (place, one.clone())));
    }
    if first.is_empty() {
        let addresses = own.iter().filter_map(|place| search.known.get(place));
        let addresses: Vec<Address> = addresses
            .flat_map(|known| known.addresses.clone())
            .collect();
        let alone = Path {
            steps: Vec::new(),
            given: own
                .first()
                .map_or_else(Vec::new, |own| places_of(code, *own, &addresses)),
            is_cut: false,
        };
        return Some(Paths {
            name,
            list: vec![alone],
            left: 0,
        });
    }
    let project = code.project;
    let path_of = |place: &Place| project.file(place.file).path();
    first.sort_by_cached_key(|(own, one)| {
        let (from, to) = (path_of(&one.function), path_of(own));
        let same = from
            .split('/')
            .zip(to.split('/'))
            .take_while(|(one, other)| one == other);
        (
            is_test(from),
            one.through.is_some(),
            Reverse(same.count()),
            from.to_owned(),
            one.word.start,
        )
    });
    let left = first.len().saturating_sub(MOST_PATHS);
    first.truncate(MOST_PATHS);
    let wanted: Vec<Place> = first.iter().map(|(_, one)| one.function).collect();
    search.go_up(&wanted, &own)?;
    let mut list: Vec<((bool, usize), Path)> = Vec::new();
    for (_, caller) in first {
        let (rank, found) = search.best(&caller, &own);
        list.push((rank, found));
    }
    list.sort_by_key(|(rank, _)| *rank);
    let list = list.into_iter().map(|(_, path)| path).collect();
    Some(Paths { name, list, left })
}

fn place_of(code: &Code, one: &Callable) -> Option<Place> {
    let project = code.project;
    let file = project.find_file(&one.path)?;
    let mut places = project.places(file);
    places.find(|&place| {
        let declared = project.declared(place);
        let is_callable = matches!(declared.kind, Kind::Function | Kind::Macro);
        is_callable && declared.word().start == one.word.start
    })
}

/// The first places where a function is given or stored.
fn places_of(code: &Code, function: Place, addresses: &[Address]) -> Vec<(String, Range<usize>)> {
    const MOST: usize = 3;
    let project = code.project;
    if addresses.is_empty() {
        // `device_initcall(start)` can make another function `start`, when the sides of its `#if`s are mixed.
        let path = project.file(function.file).path();
        let text = (code.read)(path).unwrap_or_default();
        let own = project.declared(function);
        let others = project
            .places(function.file)
            .map(|place| project.declared(place));
        let others = others.filter(|one| one.name() == own.name() && one.word() != own.word());
        let given = others.filter(|one| OpenCall::read(&text, one.word().start).is_some());
        let mut given: Vec<_> = given.map(|one| (path.to_owned(), one.word())).collect();
        given.dedup();
        return given;
    }
    let places = addresses.iter().take(MOST);
    let places = places.map(|(file, one)| (project.file(*file).path().to_owned(), one.used.word()));
    places.collect()
}

impl<T: Threads> PathSearch<'_, '_, T> {
    /// Finds who calls some functions, all at once: each file is read only once.
    fn expand(&mut self, functions: Vec<Place>) -> Option<()> {
        /// More files than this are only for the functions that are everywhere: a part of them is enough to find a way.
        const MOST_FILES: usize = 6000;
        let project = self.code.project;
        // The callers can see only its declaration.
        let mut own: HashMap<Place, Place> = HashMap::new();
        for &function in &functions {
            self.known.entry(function).or_default();
            own.insert(function, function);
            let links = View::new(project, function.file).links_of(project.declared(function));
            for declared in links.declared {
                own.entry(declared).or_insert(function);
            }
        }
        let targets = Targets::new(project, own.keys().copied());
        let mut files = targets.files(project);
        files.sort();
        files.truncate(MOST_FILES);
        let found = self.threads.all(files.len(), &|number| {
            let file = files[number];
            let view = View::new(project, file);
            let uses = view.uses_of(&targets).into_iter();
            uses.filter_map(|one| Some((*own.get(&one.to?)?, one)))
                .collect::<Vec<_>>()
        })?;
        for (file, uses) in files.iter().zip(found) {
            for (function, one) in uses {
                let known = self.known.get_mut(&function).expect("it was just added");
                let is_function = project.declared(function).kind == Kind::Function;
                let is_name = one.used.is_whole_value() && one.used.is_in_macro();
                let is_call = one.is_call() || is_name;
                match one.inside.filter(|_| is_call) {
                    Some(caller) if caller == function => {}
                    Some(caller) => {
                        if known.callers.iter().all(|known| known.function != caller) {
                            known.callers.push(Caller {
                                function: caller,
                                word: one.used.word(),
                                through: None,
                            });
                        }
                    }
                    // `device_initcall(start)`, outside of the functions, can make one that calls it.
                    None if is_function && (is_call || is_value(one.used.kind)) => {
                        known.addresses.push((*file, one));
                    }
                    None => {}
                }
            }
        }
        Some(())
    }

    /// Finds the calls through the pointers that can have some functions.
    fn follow(&mut self, functions: &[Place]) -> Option<()> {
        let project = self.code.project;
        for function in functions {
            let Some(known) = self
                .known
                .get_mut(function)
                .filter(|known| !known.is_followed)
            else {
                continue;
            };
            if known.addresses.is_empty() {
                continue;
            }
            if self.followed >= MOST_POINTERS {
                self.is_cut = true;
                return Some(());
            }
            known.is_followed = true;
            self.followed += 1;
            let mut addresses = known.addresses.clone();
            addresses.truncate(MOST_ADDRESSES);
            let spread = c_linker::pointers::spread_of(&self.code.typed(), &addresses);
            let mut next = Some(PointerSearch::new(self.code, spread));
            let mut found = Vec::new();
            while let Some(mut search) = next {
                let parts = self
                    .threads
                    .all(search.count(), &|number| search.in_file(number))?;
                let mut copies = Vec::new();
                for one in parts {
                    found.extend(one.calls);
                    copies.extend(one.copies);
                }
                next = search.with_copies(copies);
            }
            let known = self.known.get_mut(function).expect("it was just there");
            for call in found {
                let caller = place_of(self.code, &call.other);
                let Some(caller) = caller.filter(|caller| caller != function) else {
                    continue;
                };
                let word = call.places.into_iter().next();
                if known.callers.iter().all(|known| known.function != caller)
                    && project.declared(caller).is_defined()
                {
                    known.callers.extend(word.map(|word| Caller {
                        function: caller,
                        word,
                        through: call.through.clone(),
                    }));
                }
            }
        }
        Some(())
    }

    /// Goes up from some functions, until each one has a start.
    fn go_up(&mut self, wanted: &[Place], own: &[Place]) -> Option<()> {
        loop {
            // First by their names.
            loop {
                let mut left: Vec<Place> = Vec::new();
                for &function in wanted {
                    let above = self.above(function, own);
                    left.extend(
                        above
                            .into_iter()
                            .filter(|one| !self.known.contains_key(one)),
                    );
                }
                left.sort();
                left.dedup();
                let room = MOST_FUNCTIONS.saturating_sub(self.known.len());
                if left.is_empty() {
                    break;
                }
                if room == 0 {
                    self.is_cut = true;
                    break;
                }
                left.truncate(room);
                self.expand(left)?;
            }
            // Then through the pointers, only for those that don't come from the start of the program.
            let mut next: Vec<Place> = Vec::new();
            for &function in wanted {
                let costs = self.costs(function, own);
                let mut ends: Vec<(usize, Place)> = Vec::new();
                let mut is_there = false;
                for (&place, &cost) in &costs {
                    let Some(known) = self.known.get(&place) else {
                        continue;
                    };
                    if self.is_start(place) {
                        is_there = true;
                    } else if known.callers.is_empty()
                        && !known.is_followed
                        && !known.addresses.is_empty()
                    {
                        ends.push((cost, place));
                    }
                }
                if !is_there {
                    ends.sort();
                    // The closest one is enough most of the time.
                    next.extend(ends.into_iter().take(2).map(|(_, place)| place));
                }
            }
            next.sort();
            next.dedup();
            if next.is_empty() || self.followed >= MOST_POINTERS {
                self.is_cut |= !next.is_empty();
                return Some(());
            }
            self.follow(&next)?;
        }
    }

    /// `main`, or a function that comes from outside: nothing calls it, nor has its address.
    fn is_start(&self, place: Place) -> bool {
        let project = self.code.project;
        let known = self.known.get(&place);
        let is_outside = known.is_some_and(|known| {
            let is_end = known.callers.is_empty() && known.addresses.is_empty();
            is_end && project.declared(place).kind == Kind::Function
        });
        is_outside || is_main(project.name_of(place))
    }

    /// All the functions that are known to lead to this one, itself included.
    fn above(&self, function: Place, own: &[Place]) -> Vec<Place> {
        self.costs(function, own).into_keys().collect()
    }

    /// How far each function that leads to this one is.
    fn costs(&self, function: Place, own: &[Place]) -> BTreeMap<Place, usize> {
        self.ways(function, own)
            .into_iter()
            .map(|(place, (cost, _))| (place, cost))
            .collect()
    }

    /// The same, with the function and the call that come next on the best way.
    fn ways(
        &self,
        function: Place,
        own: &[Place],
    ) -> HashMap<Place, (usize, Option<(Place, Caller)>)> {
        let project = self.code.project;
        // `main` of another program that is in the same project.
        let is_apart = |caller: Place, called: Place| {
            let is_never_with = |other: Place| project.are_never_together(other.file, caller.file);
            own.iter().all(|own| is_never_with(*own))
                || is_never_with(function)
                || is_never_with(called)
        };
        let mut found = HashMap::from([(function, (0, None))]);
        let mut left = BinaryHeap::from([Reverse((0, function))]);
        while let Some(Reverse((cost, place))) = left.pop() {
            if found[&place].0 < cost || is_main(project.name_of(place)) {
                continue;
            }
            let callers = self.known.get(&place).map(|known| &known.callers);
            for caller in callers.into_iter().flatten() {
                let more = if caller.through.is_some() {
                    COST_OF_POINTER
                } else {
                    1
                };
                let cost = cost + more;
                let is_better = found
                    .get(&caller.function)
                    .is_none_or(|(known, _)| cost < *known);
                let is_right = !own.contains(&caller.function) && !is_apart(caller.function, place);
                if is_better && is_right {
                    found.insert(caller.function, (cost, Some((place, caller.clone()))));
                    left.push(Reverse((cost, caller.function)));
                }
            }
        }
        found
    }

    /// The best way to a caller, with its rank.
    fn best(&self, last: &Caller, own: &[Place]) -> ((bool, usize), Path) {
        /// `main` says more than a system call. A function that nothing calls can be one that is forgotten.
        const SYSTEM: usize = 4;
        const FORGOTTEN: usize = 20;
        const GIVEN: usize = 12;
        const MACRO: usize = 100;
        let project = self.code.project;
        let ways = self.ways(last.function, own);
        let ends = ways.iter().filter(|(place, _)| {
            let known = self.known.get(place);
            self.is_start(**place) || known.is_none_or(|known| known.callers.is_empty())
        });
        let rank = |place: Place, cost: usize| {
            let is_main = is_main(project.name_of(place));
            let is_function = project.declared(place).kind == Kind::Function;
            let more = match self.is_start(place) {
                true if is_main => 0,
                true if is_system_call(project.name_of(place)) => SYSTEM,
                true => FORGOTTEN,
                false if is_function => GIVEN,
                false => MACRO,
            };
            (is_test(project.file(place.file).path()), cost + more)
        };
        let best = ends
            .map(|(&place, (cost, _))| (rank(place, *cost), place))
            .min();
        // They only call each other.
        let (rank, start) = best.unwrap_or(((true, usize::MAX), last.function));
        let known = self.known.get(&start);
        let mut path = Path {
            steps: Vec::new(),
            given: known.map_or_else(Vec::new, |known| {
                places_of(self.code, start, &known.addresses)
            }),
            is_cut: known.is_none(),
        };
        if is_main(project.name_of(start)) {
            path.given.clear();
        }
        let mut add = |caller: &Caller| {
            path.steps.push(PathStep {
                function: callable(self.code, caller.function),
                word: caller.word.clone(),
                through: caller.through.clone(),
            });
        };
        let mut place = start;
        while let Some((_, Some((next, caller)))) = ways.get(&place) {
            add(caller);
            place = *next;
        }
        add(last);
        (rank, path)
    }
}
