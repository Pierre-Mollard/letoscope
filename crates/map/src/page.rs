//! The files of the page, that `trunk` has built in `crates/map-page`. They are inside the program.

/// A file, and what it is for the browser.
pub struct PageFile {
    pub name: &'static str,
    pub kind: &'static str,
    pub bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/page.rs"));

/// `None` when it isn't there.
pub fn file(name: &str) -> Option<&'static PageFile> {
    let name = if name.is_empty() { "index.html" } else { name };
    FILES.iter().find(|file| file.name == name)
}
