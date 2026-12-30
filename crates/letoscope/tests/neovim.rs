//! The server in the real Neovim, 0.11 or later. It isn't on every computer, so this test is only run when it is asked:
//! `cargo test -p letoscope --test neovim -- --ignored`. `NVIM` gives another program than `nvim`.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const LONGEST: Duration = Duration::from_secs(60);

const FILES: [(&str, &str); 12] = [
    ("Kconfig", "config FAST\n\tbool \"Faster\"\n"),
    ("option.c", "#ifdef CONFIG_FAST\nint option;\n#endif\n"),
    (
        "views.c",
        "#define TWICE(a) ((a) * 2)\nint sum(int first, int second);\nint views(void)\n{\n    return sum(TWICE(1),\n        2);\n}\n",
    ),
    (
        "run.c",
        "#ifdef CONFIG_FAST\nstatic void walk(void) { }\n#else\nstatic void walk(void) { walk(); }\n#endif\nvoid walk_twice(void) { walk(); walk(); }\nstruct walker { void (*step)(void); };\nstruct walker walker = { .step = walk_twice };\nvoid go(struct walker *a) { a->step(); }\n",
    ),
    (
        "queue.h",
        "void push(int a);\nstruct node { struct node *next, *previous; };\n",
    ),
    ("queue.c", "#include \"queue.h\"\nvoid push(int a) { }\n"),
    ("stack.h", "void stack_push(int a);\n"),
    (
        "stack.c",
        "#include \"stack.h\"\nvoid stack_push(int a) { }\n",
    ),
    ("clock.h", "void start(void);\n"),
    ("arm/clock.c", CLOCK),
    ("x86/clock.c", CLOCK),
    (
        "main.c",
        "#include \"queue.h\"
#include <stdio.h>
#ifdef FAST
void run(void) { }
#else
void run(void) { }
#endif
int main(void) { run(); push(1); }
int twice(int count) { return count + count; }
struct node *after(struct node *a) { return a->next; }
void say(void) { printf(\"\"); }
",
    ),
];

const CLOCK: &str = "#include \"../clock.h\"\nvoid start(void) { }\n";

/// Runs a script in Neovim, in a small project.
fn run(script: &str) {
    run_with(script, "init.lua");
}

fn run_with(script: &str, init: &str) {
    let folder =
        std::env::temp_dir().join(format!("letoscope-{script}-{init}-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    for (path, text) in FILES {
        let path = folder.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    for arguments in [&["init", "-q"][..], &["add", "."]] {
        let mut git = Command::new("git");
        let git = git.arg("-C").arg(&folder).args(arguments).status();
        assert!(git.unwrap().success());
    }
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/neovim");
    let program = std::env::var("NVIM").unwrap_or_else(|_| "nvim".into());
    let mut child = Command::new(program)
        .args(["--headless", "-u"])
        .arg(tests.join(init))
        .arg("-c")
        .arg(format!("luafile {}", tests.join(script).display()))
        .env("LETOSCOPE", env!("CARGO_BIN_EXE_letoscope"))
        .env("XDG_CACHE_HOME", folder.join(".cache"))
        .env("XDG_RUNTIME_DIR", folder.join(".run"))
        .current_dir(&folder)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Neovim starts");
    // A question that nothing answers would stop it for ever.
    let start = Instant::now();
    while child.try_wait().expect("it is a child").is_none() {
        if start.elapsed() > LONGEST {
            child.kill().expect("it is a child");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output();
    let _ = fs::remove_dir_all(&folder);
    let output = output.expect("Neovim is there");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
}

#[test]
#[ignore = "needs Neovim"]
fn navigation() {
    run("navigation.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn completion() {
    run("completion.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn changes() {
    run("changes.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn errors() {
    run("errors.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn rename() {
    run("rename.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn build() {
    run("build.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn format() {
    run("format.lua");
}

/// The key and the saves, for each `letoscope.toml`.
#[test]
#[ignore = "needs Neovim"]
fn format_key() {
    run_with("format_key.lua", "with-plugin.lua");
}

/// The same, with a clangd that would format each file that is saved.
#[test]
#[ignore = "needs Neovim and clangd"]
fn format_beside_clangd() {
    run_with("format_key.lua", "with-clangd.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn views() {
    run("views.lua");
}

/// `CLANGD` gives another program than `clangd`.
#[test]
#[ignore = "needs Neovim and clangd"]
fn beside_clangd() {
    run("beside.lua");
}

/// `SNACKS` gives the folder of snacks.nvim, to try the list of LazyVim too.
#[test]
#[ignore = "needs Neovim"]
fn plugin() {
    run_with("plugin.lua", "with-plugin.lua");
}

/// The changes that are shown before they are made.
#[test]
#[ignore = "needs Neovim"]
fn parameters() {
    run_with("parameters.lua", "with-plugin.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn settle() {
    run_with("settle.lua", "with-plugin.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn extract() {
    run_with("extract.lua", "with-plugin.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn moving() {
    run_with("moving.lua", "with-plugin.lua");
}

#[test]
#[ignore = "needs Neovim"]
fn lazyvim() {
    run_with("lazyvim.lua", "with-plugin.lua");
}

/// Only with `SNACKS`.
#[test]
#[ignore = "needs Neovim"]
fn places() {
    run_with("places.lua", "with-plugin.lua");
}
