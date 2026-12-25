//! The headers that come with a compiler or a system, whatever the project.
//!
//! A project can have its own `stdint.h`, but usually only for some of its files: `<stdint.h>` is
//! rarely the one of the project.

/// The standard C library.
const C: &[&str] = &[
    "assert",
    "complex",
    "ctype",
    "errno",
    "fenv",
    "float",
    "inttypes",
    "iso646",
    "limits",
    "locale",
    "math",
    "setjmp",
    "signal",
    "stdalign",
    "stdarg",
    "stdatomic",
    "stdbit",
    "stdbool",
    "stdckdint",
    "stddef",
    "stdint",
    "stdio",
    "stdlib",
    "stdnoreturn",
    "string",
    "tgmath",
    "threads",
    "time",
    "uchar",
    "wchar",
    "wctype",
];

/// POSIX, and the older headers of all the Unix systems.
const UNIX: &[&str] = &[
    "aio",
    "aliases",
    "alloca",
    "ar",
    "cpio",
    "dirent",
    "dlfcn",
    "elf",
    "endian",
    "err",
    "execinfo",
    "fcntl",
    "features",
    "fmtmsg",
    "fnmatch",
    "ftw",
    "getopt",
    "glob",
    "grp",
    "iconv",
    "ifaddrs",
    "langinfo",
    "libgen",
    "link",
    "malloc",
    "memory",
    "monetary",
    "mqueue",
    "netdb",
    "nl_types",
    "paths",
    "poll",
    "pthread",
    "pwd",
    "regex",
    "resolv",
    "sched",
    "search",
    "semaphore",
    "sgtty",
    "spawn",
    "strings",
    "stropts",
    "syslog",
    "tar",
    "termio",
    "termios",
    "ucontext",
    "ulimit",
    "unistd",
    "utime",
    "utmp",
    "utmpx",
    "values",
    "varargs",
    "wordexp",
];

/// The folders that contain only them.
const FOLDERS: &[&str] = &["arpa", "net", "netinet", "sys"];

/// Whether `#include <path>` names one of them.
pub(crate) fn is_system_header(path: &str) -> bool {
    let Some(path) = path.strip_suffix(".h") else {
        return false;
    };
    match path.split_once('/') {
        Some((folder, _)) => FOLDERS.contains(&folder),
        None => C.contains(&path) || UNIX.contains(&path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_headers() {
        for path in ["stdio.h", "unistd.h", "sys/types.h", "arpa/inet.h"] {
            assert!(is_system_header(path), "{path}");
        }
        for path in ["config.h", "linux/types.h", "generated/stdio.h", "stdio"] {
            assert!(!is_system_header(path), "{path}");
        }
    }
}
