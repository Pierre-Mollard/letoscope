//! `letoscope graph`, on a small project.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// It is removed at the end of the test.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(folder: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_letoscope"));
    command.arg("graph").arg(folder).output().unwrap()
}

#[test]
fn small_project() {
    let name = format!("letoscope-graph-{}", std::process::id());
    let folder = Folder(std::env::temp_dir().join(name));
    fs::create_dir_all(&folder.0).unwrap();
    let files = [
        (
            "Makefile",
            "OBJS-$(WITH_B) += b.o\nall: main.o $(OBJS-y)\n\t$(CC) -o all main.o $(OBJS-y)\n",
        ),
        (
            "ops.h",
            "struct ops { void (*run)(int a); };\nvoid b(struct ops *ops);\n",
        ),
        (
            "main.c",
            "#include \"ops.h\"\nstatic void one(int a) { }\nint main(void) { struct ops ops = { .run = one }; b(&ops); b(&ops); }\n",
        ),
        (
            "b.c",
            "#include \"ops.h\"\nvoid b(struct ops *ops) { ops->run(1); }\n",
        ),
    ];
    for (path, text) in files {
        fs::write(folder.0.join(path), text).unwrap();
    }
    let done = run(&folder.0);
    assert!(done.status.success());
    let text = String::from_utf8(done.stdout).unwrap();
    let has = |line: &str| {
        assert!(
            text.lines().any(|one| one.starts_with(line)),
            "{line}\n{text}"
        )
    };
    has("3 files");
    has("4 links, for 7 uses");
    has("file b.c");
    has("link b.c -> main.c   1 use: ops.run   possible");
    has("link main.c -> b.c   2 uses: b x2   ");
    has("link main.c -> ops.h   3 uses: b x2, ops   certain");
    has("include main.c -> ops.h   certain");
}

#[test]
fn no_folder() {
    let done = run(Path::new("/there/is/nothing/here"));
    assert!(!done.status.success());
    assert!(done.stdout.is_empty());
    assert!(!done.stderr.is_empty());
}
