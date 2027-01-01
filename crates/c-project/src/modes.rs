//! What is read of a project. When there is a choice to make, it is here and nowhere else, so that it can be
//! turned on and off. The libraries know nothing of it: they only receive paths and texts.

/// By default, all of them are on.
#[derive(Clone, Copy, Debug)]
pub struct Modes {
    /// The Makefiles and Kbuild say where the headers of each file are, which macros it gets, and which files
    /// are never built together.
    pub build_files: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Self { build_files: true }
    }
}
