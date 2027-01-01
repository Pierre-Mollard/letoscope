//! letoscope never runs another program, except itself: nothing else has to be installed.

use std::fs;
use std::path::{Path, PathBuf};

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|end| end == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn no_other_program() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut found = Vec::new();
    for one in fs::read_dir(crates).unwrap().flatten() {
        let folder = one.path().join("src");
        if folder.is_dir() {
            sources(&folder, &mut found);
        }
    }
    assert!(found.len() > 100, "the code isn't there");
    let starts = |path: &PathBuf| fs::read_to_string(path).unwrap().contains("Command::new(");
    found.retain(starts);
    // It starts letoscope again, for the project that several editors share.
    let share = crates.join("lsp/src/share.rs");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0], share);
    let text = fs::read_to_string(share).unwrap();
    assert_eq!(text.matches("Command::new(").count(), 1);
    assert!(text.contains("Command::new(env::current_exe()?)"));
}
