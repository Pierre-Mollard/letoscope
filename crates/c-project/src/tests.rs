//! What is read of a project on the disk, with each mode turned on and off.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use c_linker::View;

use crate::ask::Asked;
use crate::load::files::is_configured;
use crate::load::{
    Difference, Found, IndexFile, Modes, Old, Prepared, Reader, difference, in_order,
    project_and_build, read_project, read_with_index,
};
use crate::name::name;

const SIGNED: &str = "/* config.h.  Generated from config.h.in by configure.  */\n#define SIZE 8\n";

/// A folder that is removed at the end of the test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let name = format!("c-linker-{name}-{}", std::process::id());
        let folder = Self(std::env::temp_dir().join(name));
        for (path, text) in files {
            let path = folder.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        folder
    }

    fn git(&self, arguments: &[&str]) {
        let mut git = Command::new("git");
        let output = git.arg("-C").arg(&self.0).args(arguments).output();
        assert!(output.unwrap().status.success(), "git {arguments:?}");
    }

    /// The files that are read.
    fn files(&self, modes: Modes) -> Vec<String> {
        let (project, _) = project_and_build(&self.0, modes).unwrap();
        let files = project.files().map(|file| project.file(file));
        files.map(|file| file.path().to_owned()).collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn configured(name: &str, header: &str) -> Folder {
    let files = [
        ("a.c", "#include \"config.h\"\nint a = SIZE;\n"),
        ("config.h.in", "#undef SIZE\n"),
        ("config.h", header),
    ];
    Folder::new(name, &files)
}

#[test]
fn header_made_by_configure() {
    let modes = Modes::default();
    let folder = configured("signed", SIGNED);
    assert_eq!(folder.files(modes), ["a.c", "config.h.in"]);
    let real_first = Modes {
        templates_first: false,
        ..modes
    };
    assert_eq!(folder.files(real_first), ["a.c", "config.h"]);
    // Nothing says that `./configure` made this one.
    let folder = configured("written", "#define SIZE 8\n");
    assert_eq!(folder.files(modes), ["a.c", "config.h"]);
}

#[test]
fn makefile_made_by_configure() {
    let signed =
        "# Makefile.  Generated from Makefile.in by configure.\na.o: a.c\n\tcc -DOLD -c a.c\n";
    let files = [
        ("Makefile", signed),
        (
            "Makefile.in",
            "a.o: a.c\n\tcc -DNEW -c a.c\ninclude rules.mk\n",
        ),
        (
            "rules.mk",
            "# Generated from rules.mk.in by configure.\nb.o: b.c\n\tcc -DOLD -c b.c\n",
        ),
        ("rules.mk.in", "b.o: b.c\n\tcc -DNEW -c b.c\n"),
        ("a.c", "int a = OLD + NEW;\n"),
        ("b.c", "int b = OLD + NEW;\n"),
        // Nobody reads its template.
        ("c.c", "/* Generated from c.c.in by configure. */\nint c;\n"),
        ("c.c.in", "int @c@;\n"),
    ];
    let folder = Folder::new("makefile", &files);
    let answer = |modes, place| {
        let (project, built) = project_and_build(&folder.0, modes).unwrap();
        name(
            &Asked::new(&project, &folder.0, built.as_ref(), None),
            place,
        )
        .unwrap()
    };
    let modes = Modes::default();
    for place in ["a.c:1", "b.c:1"] {
        let found = answer(modes, place);
        assert!(found.contains("OLD, value: outside the project"), "{found}");
        assert!(
            found.contains("NEW, value: depends on the build"),
            "{found}"
        );
    }
    let real_first = Modes {
        templates_first: false,
        ..modes
    };
    let found = answer(real_first, "a.c:1");
    assert!(
        found.contains("OLD, value: depends on the build"),
        "{found}"
    );
    assert_eq!(folder.files(modes), ["a.c", "b.c", "c.c"]);
}

#[test]
fn what_configure_says() {
    let is_made = |text: &str| is_configured("config.h.in", text.as_bytes());
    for text in [
        "/* src/config.h.  Generated from config.h.in by configure.  */",
        "/* A license.\n * config.h.  Generated from a.h.in, config.h.in by configure. */\nint a;",
        "# Generated from src/config.h.in by configure.",
        "/* config.h.  Generated automatically by configure.  */",
    ] {
        assert!(is_made(text), "{text}");
    }
    for text in [
        "/* config.h.in.  Generated from configure.ac by autoheader.  */",
        "/* other.h.  Generated from other.h.in by configure.  */",
        "/* Generated from config.h.in by hand */",
        "char *a = \"Generated from config.h.in by configure.\";",
        "#define SIZE 8",
    ] {
        assert!(!is_made(text), "{text}");
    }
}

#[test]
fn files_that_git_tracks() {
    let modes = Modes::default();
    let folder = configured("tracked", SIGNED);
    folder.git(&["init", "-q"]);
    folder.git(&["add", "a.c", "config.h.in"]);
    fs::write(folder.0.join("new.c"), "int b;\n").unwrap();
    assert_eq!(folder.files(modes), ["a.c", "config.h.in"]);
    let all = Modes {
        only_tracked: false,
        ..modes
    };
    assert_eq!(folder.files(all), ["a.c", "config.h.in", "new.c"]);
    // It is then a file of the project.
    folder.git(&["add", "config.h"]);
    assert_eq!(folder.files(modes), ["a.c", "config.h"]);
}

#[test]
fn build_files() {
    let files = [
        ("Makefile", "a.o: a.c\n\tcc -Iinc -c a.c\n"),
        ("a.c", "#include \"a.h\"\nint b = SIZE;\n"),
        ("inc/a.h", "#define SIZE 1\n"),
        ("other/a.h", "#define SIZE 2\n"),
    ];
    let folder = Folder::new("build", &files);
    let answer = |modes| {
        let (project, built) = project_and_build(&folder.0, modes).unwrap();
        let asked = Asked::new(&project, &folder.0, built.as_ref(), None);
        name(&asked, "a.c:2").unwrap()
    };
    let modes = Modes::default();
    let found = answer(modes);
    assert!(found.contains("SIZE, value: certain") && !found.contains("other/a.h"));
    let without = Modes {
        build_files: false,
        ..modes
    };
    let found = answer(without);
    assert!(found.contains("SIZE, value: can't tell") && found.contains("other/a.h"));
}

/// Changes a folder, and what is different then.
fn difference_after(folder: &Folder, change: impl FnOnce()) -> Difference {
    let (modes, reader) = (Modes::default(), Reader::new(&folder.0));
    let mut old = read_project(&reader, modes).unwrap();
    change();
    let stamps = (&old.stamps, &mut old.build);
    let found = difference(&folder.0, &[], modes, stamps, |_| false);
    found.unwrap().0
}

#[test]
fn what_is_different_on_the_disk() {
    let files = [
        ("a.c", "int a;\n"),
        ("a.h", "int a;\n"),
        ("Makefile", "all: a.o\n"),
        ("README.md", "a\n"),
    ];
    let folder = Folder::new("difference", &files);
    let write = |path: &str| fs::write(folder.0.join(path), "\n\n").unwrap();
    let code = |paths: &[&str]| Difference::Code(paths.iter().map(ToString::to_string).collect());
    assert_eq!(difference_after(&folder, || ()), code(&[]));
    let found = difference_after(&folder, || {
        write("a.c");
        write("README.md");
    });
    assert_eq!(found, code(&["a.c"]));
    for path in ["a.h", "Makefile", "new.c"] {
        assert_eq!(difference_after(&folder, || write(path)), Difference::More);
    }
    // A build often writes the same thing again.
    let again = || fs::write(folder.0.join("Makefile"), "\n\n").unwrap();
    assert_eq!(difference_after(&folder, again), code(&[]));
    let remove = || fs::remove_file(folder.0.join("a.c")).unwrap();
    assert_eq!(difference_after(&folder, remove), Difference::More);
}

/// The Makefile says that the other header of the same name is the right one.
#[test]
fn only_what_can_have_changed_is_read() {
    let files = [
        ("Makefile", "main: main.c\n\tcc -Ione -o main main.c\n"),
        ("one/size.h", "#define SIZE 1\n"),
        ("two/size.h", "#define SIZE 2\n"),
        ("main.c", "#include <size.h>\nint a = SIZE;\n"),
        ("other.c", "int b;\n"),
    ];
    let folder = Folder::new("kept", &files);
    let (modes, reader) = (Modes::default(), Reader::new(&folder.0));
    let old = read_project(&reader, modes).unwrap();
    assert_eq!(old.count, 4);
    let prepare = || Prepared::read(&reader, modes).unwrap();
    let same = prepare()
        .finish(&reader, Old::Project(old.project.into()))
        .unwrap();
    assert_eq!(same.count, 0);
    let makefile = files[0].1.replace("-Ione", "-Itwo");
    fs::write(folder.0.join("Makefile"), makefile).unwrap();
    let new = prepare()
        .finish(&reader, Old::Project(same.project.into()))
        .unwrap();
    assert_eq!(new.count, 1);
    let main = new.project.find_file("main.c").unwrap();
    let (_, headers) = View::new(&new.project, main).include_at(0).unwrap();
    let paths = headers.iter().map(|(id, _)| new.project.file(*id).path());
    assert_eq!(paths.collect::<Vec<_>>(), ["two/size.h"]);
}

/// The second reading only reads what has changed, even when the project was closed.
#[test]
fn the_index_on_the_disk() {
    let files = [
        ("api.h", "#define API static\n"),
        ("main.c", "#include \"api.h\"\nAPI int a;\n"),
        ("other.c", "int b;\n"),
    ];
    let folder = Folder::new("index", &files);
    let place = Folder::new("index-of-the-user", &[]);
    let (modes, reader) = (Modes::default(), Reader::new(&folder.0));
    let index = IndexFile::in_folder(&place.0, &folder.0).unwrap();
    let count = || read_with_index(&reader, modes, &index).unwrap().count;
    let save = || {
        let found = read_with_index(&reader, modes, &index).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        index
            .clone()
            .save(&found.project, found.for_index, move || {
                sender.send(()).unwrap()
            });
        receiver.recv().unwrap();
    };
    assert_eq!(count(), 3);
    save();
    assert_eq!(count(), 0);
    fs::write(folder.0.join("api.h"), "#define API extern\n").unwrap();
    assert_eq!(count(), 2);
    fs::write(folder.0.join("new.c"), "int c;\n").unwrap();
    assert_eq!(count(), 3);
    save();
    assert_eq!(count(), 0);
    // Something else than what was written.
    let bytes = fs::read(index.path()).unwrap();
    for (at, last) in [
        (bytes.len() - 1, true),
        (3, true),
        (30, true),
        (bytes.len() / 2, false),
    ] {
        let mut bytes = bytes.clone();
        match last {
            true => bytes[at] ^= 1,
            false => bytes.truncate(at),
        }
        fs::write(index.path(), bytes).unwrap();
        assert_eq!(count(), 4);
    }
    // The one of another folder.
    let other = Folder::new("index-other", &files);
    let index_of_other = IndexFile::in_folder(&place.0, &other.0).unwrap();
    fs::write(index_of_other.path(), bytes).unwrap();
    let reader = Reader::new(&other.0);
    let found = read_with_index(&reader, modes, &index_of_other).unwrap();
    assert_eq!(found.count, 3);
}

/// An index stays as long as somebody uses it, and its project is there.
#[test]
fn old_indexes() {
    let files = [("a.c", "int a;\n")];
    let [folder, left, old, place] =
        ["used", "left", "old", "cache-of-the-user"].map(|name| Folder::new(name, &files));
    let save = |project: &Folder| {
        let index = IndexFile::in_folder(&place.0, &project.0).unwrap();
        let found = read_project(&Reader::new(&project.0), Modes::default()).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        index
            .clone()
            .save(&found.project, found.for_index, move || {
                sender.send(()).unwrap()
            });
        receiver.recv().unwrap();
        index
    };
    let (of_left, of_old) = (save(&left), save(&old));
    of_left.select_build(Some(".config")).unwrap();
    assert!(of_left.path().is_file() && of_old.path().is_file());
    fs::remove_dir_all(&left.0).unwrap();
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(100 * 24 * 3600);
    let file = fs::File::options()
        .append(true)
        .open(of_old.path())
        .unwrap();
    file.set_modified(long_ago).unwrap();
    let own = save(&folder);
    assert!(own.path().is_file() && !of_left.path().is_file() && !of_old.path().is_file());
    // The disk of the project can be away.
    assert_eq!(of_left.selected_build().as_deref(), Some(".config"));
}

/// The results come in order, while the next ones are made.
#[test]
fn results_in_order() {
    let items: Vec<usize> = (0..1000).collect();
    let work = |&item: &usize| {
        if item % 97 == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Ok(item * 2)
    };
    let all = in_order(&items, work, |found| found.collect::<Vec<_>>()).unwrap();
    assert!(all.iter().copied().eq((0..1000).map(|item| item * 2)));
    assert_eq!(in_order(&[], work, |found| found.count()).unwrap(), 0);
    let fails = |&item: &usize| match item {
        500 => Err(std::io::Error::other("no")),
        _ => Ok(item),
    };
    assert!(in_order(&items, fails, |found| found.count()).is_err());
    let crashes = |&item: &usize| match item {
        500 => panic!("on purpose"),
        _ => Ok(item),
    };
    let crash = std::panic::catch_unwind(|| in_order(&items, crashes, |found| found.count()));
    assert!(crash.is_err());
}

/// When only some code has changed, the project of the index follows it, and the build files come later.
#[test]
fn start_before_the_build_files() {
    let files = [
        (
            "Makefile",
            "prog: a.c b.c\n\tgcc -Iinclude -DFAST a.c b.c -o $@\n",
        ),
        ("include/api.h", "#define API\nAPI int f(int a);\n"),
        ("a.c", "#include <api.h>\nint main(void) { return f(1); }\n"),
        ("b.c", "#include <api.h>\nint f(int a) { return a; }\n"),
    ];
    let folder = Folder::new("late", &files);
    let place = Folder::new("late-index", &[]);
    let (modes, reader) = (Modes::default(), Reader::new(&folder.0));
    let index = IndexFile::in_folder(&place.0, &folder.0).unwrap();
    let start = || read_with_index(&reader, modes, &index).unwrap();
    let save = |found: Found| {
        let (sender, receiver) = std::sync::mpsc::channel();
        let index = index.clone();
        index.save(&found.project, found.for_index, move || {
            sender.send(()).unwrap()
        });
        receiver.recv().unwrap();
    };
    let write = |path: &str, text: &str| fs::write(folder.0.join(path), text).unwrap();
    // A file that was just written can change again with the same date.
    let wait = || std::thread::sleep(std::time::Duration::from_millis(4100));
    wait();
    save(read_project(&reader, modes).unwrap());
    write(
        "b.c",
        "#include <api.h>\nint f(int a) { return a + 1; }\nint g(void) { return f(2); }\n",
    );
    let mut found = start();
    assert_eq!((found.count, found.is_index_old), (1, false));
    assert!(found.project.find_name("g").is_some());
    let names = |found: &Found| found.ways.names().map(str::to_owned).collect::<Vec<_>>();
    assert!(names(&found).is_empty());
    let applied = found.late.take().unwrap().wait().apply(&mut found.project);
    found.ways = applied.ways.unwrap();
    assert_eq!(names(&found), names(&read_project(&reader, modes).unwrap()));
    assert_eq!(names(&found), ["a.c", "b.c"]);
    // The build files are read at once when one of them, or the list of the files, is not the same.
    write("Makefile", "prog: a.c\n\tgcc -Iinclude a.c -o $@\n");
    let found = start();
    assert!(found.late.is_none() && found.is_index_old);
    assert_eq!(names(&found), ["a.c"]);
    save(found);
    wait();
    assert!(start().late.is_some());
    write("c.c", "int h(void) { return 1; }\n");
    let found = start();
    assert!(found.late.is_none() && found.project.find_name("h").is_some());
}
