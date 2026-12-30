//! The modules of Python: `Modules/Setup` and the files beside it say which files each one has, and `Modules/makesetup`
//! writes their rules at the end of `Makefile.pre.in`.

use super::evaluator::Evaluator;
use crate::conditions::{Unknown, When};

/// The template of the Makefile.
pub(super) const NAME: &str = "Makefile.pre.in";

const SCRIPT: &str = "Modules/makesetup";
const LISTS: [&str; 3] = [
    "Modules/Setup",
    "Modules/Setup.bootstrap.in",
    "Modules/Setup.stdlib.in",
];

/// Where the script writes the objects of the modules that are inside Python, and the variable that has them here.
pub(super) const PLACE: &str = "_MODOBJS_";
const VARIABLE: &str = "MODULE_OBJECTS_OF_SETUP";

/// One line: `_json _json.c -DA`.
struct Module {
    when: When,
    is_shared: bool,
    text: String,
    line: usize,
    file: &'static str,
}

/// The text of the template, where the objects of the modules are a variable.
pub(super) fn template(text: &str) -> String {
    text.replace(PLACE, &format!("$({VARIABLE})"))
}

fn modules(all: &mut Evaluator) -> Vec<Module> {
    let mut found = Vec::new();
    for file in LISTS {
        let Some(text) = all.files.text(&at(all, file)) else {
            continue;
        };
        let mut is_shared = false;
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if let Some(kind) = line.strip_prefix('*') {
                if kind.starts_with("disabled") {
                    break;
                }
                // `*@MODULE_BUILDTYPE@*` is `shared`, unless the user asks for something else.
                is_shared = !kind.starts_with("static");
                continue;
            }
            let mut when = When::ALWAYS;
            let mut text = line;
            // `@MODULE_ZLIB_TRUE@` is a `#` where there is no such library.
            if let Some((name, rest)) = line
                .strip_prefix('@')
                .and_then(|rest| rest.split_once("_TRUE@"))
            {
                let unknown = all.conditions.unknown(Unknown::Configure(name.into()));
                when = all.conditions.is_on(unknown, false);
                text = rest;
            }
            let is_module = text.split_whitespace().count() > 1 && !text.contains('=');
            if is_module || text.contains(" -D") {
                found.push(Module {
                    when,
                    is_shared,
                    text: text.to_owned(),
                    line: number + 1,
                    file,
                });
            }
        }
    }
    found
}

fn at(all: &Evaluator, path: &str) -> String {
    match &*all.folder {
        "" => path.to_owned(),
        folder => format!("{folder}/{path}"),
    }
}

/// The object files of a module, with their sources, and its other words.
fn parts(module: &Module) -> (Vec<(String, String)>, String) {
    let words = module.text.split_whitespace().skip(1);
    let (sources, others): (Vec<&str>, Vec<&str>) = words.partition(|word| word.ends_with(".c"));
    let objects = sources.into_iter().map(|source| {
        let stem = source.trim_end_matches(".c");
        (format!("Modules/{stem}.o"), format!("Modules/{source}"))
    });
    (objects.collect(), others.join(" "))
}

/// Gives the objects of the modules that are inside Python, before the template is read.
pub(super) fn start(all: &mut Evaluator) {
    all.read(&format!("{VARIABLE} =\n"), 0, When::ALWAYS);
    for module in modules(all).iter().filter(|module| !module.is_shared) {
        for (object, _) in parts(module).0 {
            all.read(&format!("{VARIABLE} += {object}\n"), 0, module.when);
        }
    }
}

/// Adds the rules of all the modules, once the template is read.
pub(super) fn finish(all: &mut Evaluator) {
    if !all.files.has(&at(all, SCRIPT)) {
        return;
    }
    for module in modules(all) {
        let name = module.text.split_whitespace().next().unwrap_or_default();
        let (objects, others) = parts(&module);
        let flags = match module.is_shared {
            true => "$(PY_STDMODULE_CFLAGS) $(CCSHARED)",
            false => "$(PY_BUILTIN_MODULE_CFLAGS)",
        };
        let options = others.split_whitespace();
        let options: Vec<_> = options
            .filter(|word| word.starts_with(['-', '$']))
            .collect();
        let options = options.join(" ");
        let mut text = String::new();
        let mut names = Vec::new();
        for (object, source) in &objects {
            text += &format!("{object}: {source}\n\t$(CC) {options} {flags} -c $< -o $@\n");
            names.push(object.as_str());
        }
        if module.is_shared {
            let names = names.join(" ");
            text += &format!(
                "Modules/{name}$(EXT_SUFFIX): {names}\n\t$(CC) -shared {names} {others} -o $@\n"
            );
        }
        let place = crate::Place {
            file: at(all, module.file).into(),
            line: module.line,
        };
        let around = std::mem::replace(&mut all.place, place);
        all.read(&text, 0, module.when);
        all.close_rules(module.when);
        all.place = around;
    }
}
