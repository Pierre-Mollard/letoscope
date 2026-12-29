//! What is read of a project. When there is a choice to make, it is here and nowhere else, so that it can be
//! turned on and off. The libraries know nothing of it: they only receive paths and texts.

/// By default, all of them are on.
#[derive(Clone, Copy, Debug)]
pub struct Modes {
    /// Only the files that git tracks. What a build left behind is then not seen, nor a new file before
    /// `git add`. Where git knows nothing, all the files are read.
    pub only_tracked: bool,
    /// Without git, a header or a Makefile that `./configure` made is left out when its template is there. It
    /// only shows one compilation path, and the template shows them all.
    pub templates_first: bool,
    /// The Makefiles and Kbuild say where the headers of each file are, which macros it gets, and which files
    /// are never built together.
    pub build_files: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Self {
            only_tracked: true,
            templates_first: true,
            build_files: true,
        }
    }
}
