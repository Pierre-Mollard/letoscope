//! The content of the files of the project.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::facts::FileNumber;

/// The files, by the number that `Shared` gave them. Each one is read when it is needed.
pub struct Texts {
    pub folder: PathBuf,
    pub paths: Vec<String>,
    known: Mutex<HashMap<FileNumber, Arc<Vec<u8>>>>,
}

impl Texts {
    pub fn new(folder: PathBuf, paths: Vec<String>) -> Self {
        Self {
            folder,
            paths,
            known: Mutex::default(),
        }
    }

    pub fn get(&self, file: FileNumber) -> Arc<Vec<u8>> {
        let mut known = self.known.lock().expect("no thread stops here");
        let text = known.entry(file).or_insert_with(|| {
            let text = fs::read(&self.paths[file as usize]);
            Arc::new(text.unwrap_or_default())
        });
        text.clone()
    }

    /// The path of a file, from the folder of the project.
    pub fn path(&self, file: FileNumber) -> &str {
        let path = Path::new(&self.paths[file as usize]);
        let inside = path.strip_prefix(&self.folder).ok();
        inside.and_then(Path::to_str).unwrap_or_default()
    }

    /// `src/main.c:12`
    pub fn place(&self, file: FileNumber, offset: u32) -> String {
        let text = self.get(file);
        let before = &text[..(offset as usize).min(text.len())];
        let line = 1 + before.iter().filter(|byte| **byte == b'\n').count();
        format!("{}:{line}", self.path(file))
    }
}

/// The name written at an offset.
pub fn word(text: &[u8], offset: usize) -> String {
    let text = text.get(offset..).unwrap_or_default();
    let is_letter = |byte: &&u8| byte.is_ascii_alphanumeric() || **byte == b'_';
    let word: Vec<u8> = text.iter().take_while(is_letter).copied().collect();
    String::from_utf8_lossy(&word).into_owned()
}
