//! Commands to try the linker by hand and to check it on whole projects.

mod ask;
mod calls;
mod check;
mod files;
mod includes;
mod name;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use ask::{Asked, OneBuild};
use c_linker::Project;
use c_project as load;

const USAGE: &str = "\
Usage:
  c-linker check <folder>              print the share of each kind of link, and the missing headers
  c-linker name <folder> <place>       print what the names at a place refer to
  c-linker where <folder> <what>       print where something is defined, declared and used
  c-linker callers <folder> <what> [depth]
                                       print what calls a function, then what calls these ones
  c-linker calls <folder> <what> [depth]
                                       print what a function calls, then what these ones call
  c-linker files <folder> <file>       print the files that a file really uses, and those that use it
  c-linker includes <folder> <file>    print what each #include of a file is good for, or, for a
                                       folder, those whose own content isn't used
  c-linker ask <folder>                read the project once, then answer the questions typed, such
                                       as `where mutex_lock` or `callers src/main.c:12 3`.
                                       After a change in a file, `update src/main.c` reads it again,
                                       and only the files that depend on it

  c-linker builds <folder>             list the files that describe a build: .config and
                                       compile_commands.json
  c-linker left-out <folder> <file>    print the lines of a file that a build doesn't compile

`--build <file>`, before the question, looks at one build: --build .config where linux mutex_lock_io.
Values also describe one: --build \"BUILD_TLS=yes MALLOC=libc\". For `ask`, `build <file>` selects one,
and `build` alone comes back to all of them.

`--pointers`, before `check` or a question, first follows the types of the whole project, to know which
functions each call through a field can reach. For Linux, it takes a minute more.

A place is a file from the folder, and a line: src/main.c:12, or src/main.c:12:4 for only one name.
<what> is a place, or a name for everything that has this name.";

const QUESTIONS: [&str; 7] = [
    "name", "where", "callers", "calls", "files", "includes", "left-out",
];

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let (with_pointers, arguments) = match &arguments[..] {
        ["--pointers", rest @ ..] => (true, rest),
        rest => (false, rest),
    };
    let (build, arguments) = match arguments {
        ["--build", build, rest @ ..] => (Some(*build), rest),
        rest => (None, rest),
    };
    let result = match *arguments {
        ["builds", folder] => {
            let folder = Path::new(folder);
            let all = load::builds(folder).into_iter();
            for name in all.chain(load::configurations(folder)) {
                println!("{name}");
            }
            Ok(())
        }
        ["check", folder] => check(Path::new(folder), (build, with_pointers)),
        ["ask", folder] if !with_pointers => ask(Path::new(folder), build),
        [question, folder, ref about @ ..]
            if QUESTIONS.contains(&question) && !about.is_empty() =>
        {
            let folder = Path::new(folder);
            answer(folder, (build, with_pointers), question, &about.join(" "))
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // The reader stopped early, for example `| head`.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("c-linker: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check(folder: &Path, (build, with_pointers): (Option<&str>, bool)) -> io::Result<()> {
    let found = read_with(folder, build, with_pointers)?;
    let mut out = check::check(&found.project)?;
    out += &explained(&found);
    io::stdout().write_all(out.as_bytes())
}

/// What says how the C files are compiled.
fn explained(found: &load::Found) -> String {
    let mut by: BTreeMap<String, usize> = BTreeMap::new();
    let paths = found
        .project
        .files()
        .map(|file| found.project.file(file).path());
    for path in paths.filter(|path| path.ends_with(".c")) {
        let name = match found.ways.explained(path, found.built.as_ref()) {
            load::Explained::ByProject => "the files of the project".into(),
            load::Explained::ByBuild(file) => format!("{file}, that a build left behind"),
            load::Explained::ByNothing => "nothing".into(),
        };
        *by.entry(name).or_default() += 1;
    }
    let lines = by
        .iter()
        .map(|(name, count)| format!("  {count:6}  {name}\n"));
    format!(
        "how the C files are compiled is said by:\n{}",
        lines.collect::<String>()
    )
}

/// The project, with the calls through a pointer when they are wanted.
fn read_with(folder: &Path, build: Option<&str>, with_pointers: bool) -> io::Result<load::Found> {
    let leftovers = leftovers(folder, build);
    let reader = load::Reader {
        leftovers: &leftovers,
        ..load::Reader::new(folder)
    };
    let mut found = load::read_project(&reader, load::Modes::default())?;
    if with_pointers {
        let system = load::System::read(&found.project, found.system.clone())?;
        load::follow_pointers(&mut found.project, &reader, &system)?;
    }
    Ok(found)
}

fn answer(
    folder: &Path,
    (build, with_pointers): (Option<&str>, bool),
    question: &str,
    about: &str,
) -> io::Result<()> {
    let found = read_with(folder, build, with_pointers)?;
    let build = build
        .map(|name| OneBuild::read(folder, &found, name, None))
        .transpose()?;
    let asked = Asked::new(&found.project, folder, found.built.as_ref(), build.as_ref());
    if let Some(build) = &build {
        println!("{}", build.title());
    }
    io::stdout().write_all(answer_to(&asked, question, about)?.as_bytes())
}

fn answer_to(asked: &Asked, question: &str, about: &str) -> io::Result<String> {
    match question {
        "name" => name::name(asked, about),
        "where" => name::find(asked, about),
        "callers" => calls::callers(asked, about),
        "calls" => calls::calls(asked, about),
        "files" => files::files(asked, about),
        "includes" => includes::includes(asked, about),
        "left-out" => name::left_out(asked, about),
        _ => Ok(format!("unknown question: {question}\n")),
    }
}

fn ask(folder: &Path, build: Option<&str>) -> io::Result<()> {
    let mut found = read(folder, build)?;
    let mut build = build
        .map(|name| OneBuild::read(folder, &found, name, None))
        .transpose()?;
    let mut lines = io::stdin().lock().lines();
    loop {
        // Each change of the project needs a new one: it keeps the lines of the files.
        let asked = Asked::new(&found.project, folder, found.built.as_ref(), build.as_ref());
        let (question, about) = loop {
            let Some(line) = lines.next() else {
                return Ok(());
            };
            let line = line?;
            let (question, about) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
            match question {
                "" => {}
                "update" | "build" => {
                    let about = about.trim().trim_start_matches("./");
                    break (question.to_owned(), about.to_owned());
                }
                _ => {
                    let answer = answer_to(&asked, question, about.trim())?;
                    io::stdout().write_all(answer.as_bytes())?;
                    io::stdout().flush()?;
                }
            }
        };
        let start = Instant::now();
        if question == "build" {
            // The Makefiles are read for one value at a time.
            if found.ways.left.choice.is_some() {
                found = read(folder, Some(&about))?;
            }
            let one = match &*about {
                "" => Ok(None),
                name => OneBuild::read(folder, &found, name, build.as_ref()).map(Some),
            };
            match one {
                Ok(one) => {
                    let title = one
                        .as_ref()
                        .map_or("all the builds".into(), OneBuild::title);
                    println!("{title}, in {:.0?}", start.elapsed());
                    build = one;
                }
                Err(error) => println!("{error}"),
            }
            continue;
        }
        let changed = about;
        let reader = load::Reader::new(folder);
        let update = |project: &mut Project| -> io::Result<Option<usize>> {
            let Some(count) = load::update(project, &reader, &changed)? else {
                return Ok(None);
            };
            let old: Vec<_> = project.old_files().collect();
            let changed = load::read_old(project, &reader, &old);
            Ok(changed.is_empty().then_some(count + old.len()))
        };
        match update(&mut found.project) {
            Ok(Some(count)) => {
                let (count, time) = (ask::count(count, "file"), start.elapsed().as_secs_f32());
                println!("{count} read again in {time:.2} s");
            }
            Ok(None) => {
                let name = build.as_ref().map(OneBuild::name);
                found = read(folder, name)?;
            }
            Err(error) => println!("{error}"),
        }
    }
}

/// `BOARD=uno` can change what is read: see [`load::Leftovers`].
fn leftovers(folder: &Path, build: Option<&str>) -> load::Leftovers {
    build.map_or(load::Leftovers::ALL, |name| {
        load::Leftovers::of_values(folder, name)
    })
}

/// Reads the project, and says how long it took.
fn read(folder: &Path, build: Option<&str>) -> io::Result<load::Found> {
    let start = Instant::now();
    let leftovers = leftovers(folder, build);
    let reader = load::Reader {
        leftovers: &leftovers,
        ..load::Reader::new(folder)
    };
    let found = load::read_project(&reader, load::Modes::default())?;
    let count = found.project.files().count();
    let time = start.elapsed().as_secs_f32();
    eprintln!("{count} files read in {time:.1} s. Ask a question, such as: name src/main.c:12");
    Ok(found)
}
