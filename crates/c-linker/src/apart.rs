//! The files that are never compiled for the same build: `mutex.c` and `rtmutex_api.c`.

use std::fmt;

/// Says whether two files are never compiled for the same build, from their paths.
type Asked = dyn Fn(&str, &str) -> bool + Send + Sync;

/// What the build says of two files. It is asked each time, so the answer must be quick.
#[derive(Default)]
pub(crate) struct Apart {
    asked: Option<Box<Asked>>,
}

impl fmt::Debug for Apart {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Apart").finish_non_exhaustive()
    }
}

impl Apart {
    pub fn new(asked: impl Fn(&str, &str) -> bool + Send + Sync + 'static) -> Self {
        Self {
            asked: Some(Box::new(asked)),
        }
    }

    /// `false` when nothing is known.
    pub fn are_apart(&self, one: &str, other: &str) -> bool {
        self.asked.as_ref().is_some_and(|asked| asked(one, other))
    }

    pub fn is_known(&self) -> bool {
        self.asked.is_some()
    }
}
