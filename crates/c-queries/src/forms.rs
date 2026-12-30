//! What is written with a name that is accepted: the parentheses of a call, the braces of a `while`... And the words that are
//! not names of the code: the directives, and the attributes.

use c_linker::system::value;
use c_linker::types::Spot;
use c_linker::{Kind, Place};
use c_parser::{TokenKind, UseKind};

use crate::expected::Expected;
use crate::known::Known;
use crate::text::Text;

/// A text with some places to fill, in their order. The cursor ends in the last one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form(pub Vec<String>);

impl Form {
    /// `|` is a place to fill.
    fn new(text: &str) -> Self {
        Self(text.split('|').map(str::to_owned).collect())
    }

    /// Without its places: `while () { }`.
    pub fn shown(&self) -> String {
        let text = self.0.concat();
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

/// The statements that have more than their first word.
pub fn of_statement(word: &str) -> Option<Form> {
    Some(Form::new(match word {
        "do" => "do {\n\t|\n} while (|);",
        "for" => "for (|; |; |) {\n\t|\n}",
        "if" => "if (|) {\n\t|\n}",
        "switch" => "switch (|) {\ncase |:\n\t|\n\tbreak;\n}",
        "while" => "while (|) {\n\t|\n}",
        _ => return None,
    }))
}

/// After `#`. The ones that close or cut an `#if` are only there in one.
pub const DIRECTIVES: [&str; 11] = [
    "include",
    "define",
    "ifdef",
    "ifndef",
    "if",
    "undef",
    "pragma",
    "pragma once",
    "error",
    "warning",
    "line",
];
pub const DIRECTIVES_INSIDE: [&str; 3] = ["endif", "else", "elif"];

/// `__attribute__((...))`. `|` is what it needs.
pub const ATTRIBUTES: [&str; 48] = [
    "unused",
    "packed",
    "aligned(|)",
    "noreturn",
    "deprecated",
    "format(printf, |, |)",
    "weak",
    "section(\"|\")",
    "always_inline",
    "noinline",
    "nonnull",
    "warn_unused_result",
    "used",
    "constructor",
    "destructor",
    "cleanup(|)",
    "const",
    "pure",
    "malloc",
    "hot",
    "cold",
    "alias(\"|\")",
    "visibility(\"|\")",
    "fallthrough",
    "returns_nonnull",
    "sentinel",
    "vector_size(|)",
    "may_alias",
    "mode(|)",
    "nothrow",
    "leaf",
    "flatten",
    "naked",
    "interrupt",
    "no_instrument_function",
    "optimize(\"|\")",
    "target(\"|\")",
    "transparent_union",
    "designated_init",
    "nonstring",
    "access(|)",
    "alloc_size(|)",
    "error(\"|\")",
    "warning(\"|\")",
    "gnu_inline",
    "artificial",
    "externally_visible",
    "tls_model(\"|\")",
];

/// `[[...]]`, of C23.
pub const STANDARD_ATTRIBUTES: [&str; 7] = [
    "nodiscard",
    "maybe_unused",
    "deprecated",
    "fallthrough",
    "noreturn",
    "unsequenced",
    "reproducible",
];

/// An attribute, and its form when it has something to fill.
pub fn attribute(text: &str) -> (&str, Option<Form>) {
    match text.split_once('(') {
        Some((name, _)) => (name, Some(Form::new(text))),
        None => (text, None),
    }
}

/// What an attribute does.
pub fn about_attribute(name: &str) -> Option<&'static str> {
    Some(match name {
        "unused" => "No warning when nothing uses it.",
        "maybe_unused" => "No warning when nothing uses it.",
        "packed" => {
            "No hole between the fields: some of them are then not aligned, and slower to read."
        }
        "aligned" => "Its address is a multiple of this number.",
        "noreturn" => "The function never returns.",
        "deprecated" => "It is old: the compiler warns where it is used, with this text.",
        "format" => {
            "The arguments must match the text, as for `printf`: the kind, the number of the parameter that has the text, and the number of the first value."
        }
        "weak" => "Another definition of the same name replaces it, without an error.",
        "section" => "It is put in this part of the program.",
        "always_inline" => "It is always copied where it is called.",
        "noinline" => "It is never copied where it is called.",
        "nonnull" => {
            "These parameters are never `NULL`: the compiler can remove the tests of them."
        }
        "warn_unused_result" => "The compiler warns when a call forgets the result.",
        "nodiscard" => "The compiler warns when a call forgets the result.",
        "used" => "It is kept in the program, even when nothing seems to use it.",
        "constructor" => "It is called before `main`.",
        "destructor" => "It is called after `main`, or by `exit`.",
        "cleanup" => "This function is called with its address, at the end of its block.",
        "const" => "The result only depends on the arguments: the compiler can call it less often.",
        "pure" => {
            "It changes nothing: the compiler can call it less often. The result can depend on the memory."
        }
        "malloc" => "The pointer that it returns is a new one: nothing else leads to this memory.",
        "hot" => "It is called often: it is made faster.",
        "cold" => {
            "It is rarely called: it is made smaller, and the paths that lead to it are the unlikely ones."
        }
        "alias" => "It is another name for this function or this variable.",
        "visibility" => "Whether the programs that use the library see it.",
        "fallthrough" => "The next `case` is executed too, and it is wanted.",
        "returns_nonnull" => "It never returns `NULL`.",
        "sentinel" => "The last argument must be `NULL`.",
        "vector_size" => "Several values at once, on this number of bytes.",
        "may_alias" => "It can be at the same place as something of another type.",
        "mode" => "The size of the number: `QI`, `HI`, `SI` and `DI` have 1, 2, 4 and 8 bytes.",
        "nothrow" => "It never throws an exception of C++.",
        "leaf" => "It never calls back the file that calls it.",
        "flatten" => "All that it calls is copied in it.",
        "naked" => "The compiler adds nothing before nor after its code, that must be assembly.",
        "interrupt" => "It is called by an interruption: it keeps all the registers.",
        "no_instrument_function" => "It is left out of the measures of the calls.",
        "optimize" => "It is compiled with these options.",
        "target" => "It is compiled for this processor.",
        "transparent_union" => "An argument can be any of its fields, without a cast.",
        "designated_init" => "The fields must be named in `{ .a = 1 }`.",
        "nonstring" => "It is not a text: it can have no 0 at the end.",
        "access" => {
            "How the function uses the memory of a pointer: `read_only`, `write_only`, `read_write` or `none`."
        }
        "alloc_size" => "Which parameters say how much memory it returns.",
        "error" => {
            "A call that is still there after the optimizations is an error, with this text."
        }
        "warning" => {
            "A call that is still there after the optimizations is a warning, with this text."
        }
        "gnu_inline" => "`extern inline` as before C99: this code is only for the copies.",
        "artificial" => "The debugger shows it as a part of the function that calls it.",
        "externally_visible" => "It is kept, even when the whole program is compiled at once.",
        "tls_model" => "How the variable of a thread is found.",
        "unsequenced" => "The same arguments give the same result, and nothing else changes.",
        "reproducible" => "Calling it twice does the same as once.",
        _ => return None,
    })
}

/// The names of the C library that a file often needs, with their header. A function has `(`, and `)` when it takes nothing.
const LIBRARY: &[(&str, &str)] = &[
    ("assert.h", "assert( static_assert("),
    (
        "ctype.h",
        "isalnum( isalpha( isblank( iscntrl( isdigit( isgraph( islower( isprint( ispunct( isspace( isupper( isxdigit( tolower( toupper(",
    ),
    (
        "errno.h",
        "errno EACCES EAGAIN EBADF EBUSY EEXIST EFAULT EINTR EINVAL EIO ENOENT ENOMEM ENOSPC ENOSYS ENOTSUP EPERM EPIPE ERANGE ETIMEDOUT EWOULDBLOCK",
    ),
    (
        "fcntl.h",
        "open( creat( fcntl( O_APPEND O_CLOEXEC O_CREAT O_EXCL O_NONBLOCK O_RDONLY O_RDWR O_TRUNC O_WRONLY",
    ),
    (
        "float.h",
        "DBL_EPSILON DBL_MAX DBL_MIN FLT_EPSILON FLT_MAX FLT_MIN",
    ),
    (
        "inttypes.h",
        "PRId32 PRId64 PRIi32 PRIi64 PRIu32 PRIu64 PRIx32 PRIx64 PRIX32 PRIX64 PRIuPTR PRIxPTR SCNu32 SCNu64 strtoimax( strtoumax(",
    ),
    (
        "limits.h",
        "CHAR_BIT CHAR_MAX CHAR_MIN INT_MAX INT_MIN LLONG_MAX LLONG_MIN LONG_MAX LONG_MIN PATH_MAX SCHAR_MAX SCHAR_MIN SHRT_MAX SHRT_MIN UCHAR_MAX UINT_MAX ULLONG_MAX ULONG_MAX USHRT_MAX",
    ),
    (
        "locale.h",
        "setlocale( localeconv() LC_ALL LC_CTYPE LC_NUMERIC",
    ),
    (
        "math.h",
        "ceil( cos( exp( fabs( floor( fmax( fmin( fmod( hypot( isfinite( isinf( isnan( log( log10( log2( pow( round( sin( sqrt( tan( trunc( HUGE_VAL INFINITY M_PI NAN",
    ),
    ("poll.h", "poll( POLLERR POLLHUP POLLIN POLLOUT"),
    (
        "pthread.h",
        "pthread_cond_broadcast( pthread_cond_destroy( pthread_cond_init( pthread_cond_signal( pthread_cond_wait( pthread_create( pthread_detach( pthread_exit( pthread_join( pthread_mutex_destroy( pthread_mutex_init( pthread_mutex_lock( pthread_mutex_unlock( pthread_self() PTHREAD_COND_INITIALIZER PTHREAD_MUTEX_INITIALIZER",
    ),
    ("setjmp.h", "longjmp( setjmp("),
    (
        "signal.h",
        "kill( raise( sigaction( sigaddset( sigemptyset( signal( sigprocmask( SA_RESTART SIGABRT SIGALRM SIGCHLD SIGHUP SIGINT SIGKILL SIGPIPE SIGSEGV SIGTERM SIGUSR1 SIGUSR2 SIG_DFL SIG_ERR SIG_IGN",
    ),
    (
        "stdatomic.h",
        "atomic_compare_exchange_strong( atomic_compare_exchange_weak( atomic_exchange( atomic_fetch_add( atomic_fetch_sub( atomic_init( atomic_load( atomic_store( memory_order_acquire memory_order_relaxed memory_order_release memory_order_seq_cst",
    ),
    (
        "stdio.h",
        "clearerr( fclose( fdopen( feof( ferror( fflush( fgetc( fgets( fileno( fopen( fprintf( fputc( fputs( fread( freopen( fscanf( fseek( ftell( fwrite( getc( getchar() getline( perror( popen( pclose( printf( putc( putchar( puts( remove( rename( rewind( scanf( setbuf( setvbuf( snprintf( sprintf( sscanf( tmpfile() ungetc( vfprintf( vprintf( vsnprintf( vsprintf( BUFSIZ EOF SEEK_CUR SEEK_END SEEK_SET stderr stdin stdout",
    ),
    (
        "stdlib.h",
        "abort() abs( atexit( atof( atoi( atol( atoll( bsearch( calloc( exit( free( getenv( labs( malloc( mkstemp( qsort( rand() realloc( setenv( srand( strtod( strtol( strtoll( strtoul( strtoull( system( unsetenv( EXIT_FAILURE EXIT_SUCCESS RAND_MAX",
    ),
    (
        "string.h",
        "memchr( memcmp( memcpy( memmove( memset( strcat( strchr( strcmp( strcpy( strcspn( strdup( strerror( strlen( strncat( strncmp( strncpy( strndup( strnlen( strpbrk( strrchr( strspn( strstr( strtok( strtok_r(",
    ),
    ("strings.h", "bzero( ffs( strcasecmp( strncasecmp("),
    (
        "sys/mman.h",
        "mmap( mprotect( munmap( MAP_ANONYMOUS MAP_FAILED MAP_PRIVATE MAP_SHARED PROT_EXEC PROT_NONE PROT_READ PROT_WRITE",
    ),
    (
        "sys/socket.h",
        "accept( bind( connect( getsockopt( listen( recv( recvfrom( send( sendto( setsockopt( shutdown( socket( AF_INET AF_INET6 AF_UNIX SOCK_DGRAM SOCK_STREAM SOL_SOCKET SO_REUSEADDR",
    ),
    (
        "sys/stat.h",
        "chmod( fstat( lstat( mkdir( stat( umask( S_ISDIR( S_ISREG(",
    ),
    ("sys/time.h", "gettimeofday("),
    (
        "sys/wait.h",
        "wait( waitpid( WEXITSTATUS( WIFEXITED( WIFSIGNALED( WNOHANG WTERMSIG(",
    ),
    (
        "time.h",
        "asctime( clock() clock_gettime( ctime( difftime( gmtime( gmtime_r( localtime( localtime_r( mktime( nanosleep( strftime( time( CLOCKS_PER_SEC CLOCK_MONOTONIC CLOCK_REALTIME",
    ),
    (
        "unistd.h",
        "access( alarm( chdir( close( dup( dup2( execv( execve( execvp( fork() fsync( ftruncate( getcwd( getopt( getpid() getppid() getuid() isatty( link( lseek( pipe( read( rmdir( sleep( symlink( sysconf( unlink( usleep( write( STDERR_FILENO STDIN_FILENO STDOUT_FILENO",
    ),
];

/// A name of the C library.
pub struct LibraryName {
    pub name: &'static str,
    pub header: &'static str,
    /// `None` when it isn't a function. Otherwise, whether it takes something.
    pub call: Option<bool>,
}

pub fn headers() -> impl Iterator<Item = &'static str> {
    LIBRARY.iter().map(|(header, _)| *header)
}

pub fn library() -> impl Iterator<Item = LibraryName> {
    LIBRARY.iter().flat_map(|&(header, names)| {
        names.split(' ').map(move |text| {
            let name = text.trim_end_matches(['(', ')']);
            LibraryName {
                name,
                header,
                call: (name.len() < text.len()).then(|| !text.ends_with(')')),
            }
        })
    })
}

/// The parentheses of a call. The cursor goes inside when it takes something.
pub fn of_call(name: &str, takes_something: bool) -> Form {
    Form(match takes_something {
        true => vec![format!("{name}("), ")".to_owned()],
        false => vec![format!("{name}()"), String::new()],
    })
}

/// Whether a function or a macro takes something. `None` for what isn't called.
pub fn takes_something(known: &Known, file: Spot, place: Place) -> Option<bool> {
    let project = known.project_of(file);
    let declared = project.declared(place);
    let text = known.text(file)?;
    let after = text.get(declared.word().end..declared.range().end)?;
    match declared.kind {
        Kind::Function => {}
        // `#define A (1)` takes nothing.
        Kind::Macro if after.starts_with(b"(") => {}
        _ => return None,
    }
    let after = after.trim_ascii_start().strip_prefix(b"(")?;
    let end = after.iter().position(|byte| *byte == b')')?;
    let inside = after[..end].trim_ascii();
    Some(!inside.is_empty() && inside != b"void")
}

/// Whether a function that is written at an offset is called there: in the code of a function, and not where its address is
/// taken.
pub fn is_called(text: &Text, word: usize, end: usize) -> bool {
    // `push|(1)`
    let bytes = text.source.bytes();
    let after = bytes[end..]
        .iter()
        .find(|byte| !matches!(byte, b' ' | b'\t'));
    if after == Some(&b'(') {
        return false;
    }
    let mut before = text.before(word);
    if before.next().is_some_and(|index| text.is(index, &["&"])) {
        let mut before = text.before(word).skip(1);
        // `a & push()`
        let is_value = before.next().is_some_and(|index| {
            let kind = text.tokens[index].kind;
            matches!(kind, TokenKind::Word | TokenKind::Number) && !text.is(index, &["return"])
                || text.is(index, &[")", "]"])
        });
        if !is_value {
            return false;
        }
    }
    // The braces around it, from the inside.
    let mut depth = 0;
    let mut is_in_code = false;
    let mut before = text.before(word).peekable();
    while let Some(index) = before.next() {
        if text.is(index, &["}", ")", "]"]) {
            depth += 1;
        } else if text.is(index, &["{", "(", "["]) {
            depth -= 1;
        }
        if depth >= 0 {
            continue;
        }
        depth = 0;
        if !text.is(index, &["{"]) {
            continue;
        }
        let is_list = before
            .peek()
            .is_some_and(|&index| text.is(index, &["=", ",", "{", "(", "return", "["]));
        if is_list && !is_in_code {
            return false;
        }
        is_in_code |= before.peek().is_some_and(|&index| text.is(index, &[")"]));
        if is_in_code {
            return true;
        }
    }
    false
}

/// Whether what is expected is a function, and not what it returns: `signal(SIGINT, stop)`.
pub fn is_function_wanted(known: &Known, file: Spot, wanted: &Expected) -> bool {
    if wanted.is_function() {
        return true;
    }
    let Some(name) = wanted.type_name() else {
        return false;
    };
    let is_pointer = |file: Spot, place: Place| {
        let declared = known.project_of(file).declared(place);
        let text = known.text(file);
        let code = text.as_ref().and_then(|text| text.get(declared.range()));
        declared.kind == Kind::Typedef
            && code.is_some_and(|code| {
                let code: Vec<u8> = code
                    .iter()
                    .copied()
                    .filter(|byte| !byte.is_ascii_whitespace())
                    .collect();
                code.windows(2).any(|two| two == b"(*")
            })
    };
    let project = known.project_of(file);
    let own = project.find_name(name).map(|id| project.declared_as(id));
    let own = own.unwrap_or_default().iter();
    let mut own = own.map(|&place| (Spot::own(place.file), place));
    if own.any(|(file, place)| is_pointer(file, place)) {
        return true;
    }
    let found = known.in_system(file, name, UseKind::Type, |kind| kind == Kind::Typedef);
    found.places.iter().any(|(place, when)| {
        let file = Spot {
            is_system: true,
            file: place.file,
        };
        value(when) != Some(false) && is_pointer(file, *place)
    })
}

/// What the text before the cursor is waiting for, when it isn't a name of the code.
pub enum Waiting {
    /// After `#`. Whether an `#if` is open.
    Directive { is_inside: bool },
    /// Whether it is `[[...]]`.
    Attribute { is_standard: bool },
}

impl Waiting {
    /// `word` is where the word being typed starts.
    pub fn find(text: &[u8], word: usize) -> Option<Self> {
        let before = &text[..word];
        let line = before.rsplit(|byte| *byte == b'\n').next()?;
        let blank = |text: &[u8]| text.iter().all(u8::is_ascii_whitespace);
        if let Some(at) = line.iter().position(|byte| *byte == b'#')
            && blank(&line[..at])
            && blank(&line[at + 1..])
        {
            let mut depth = 0;
            for line in before.split(|byte| *byte == b'\n') {
                let line = line.trim_ascii_start();
                let Some(name) = line.strip_prefix(b"#") else {
                    continue;
                };
                let name = name.trim_ascii_start();
                depth += i32::from(name.starts_with(b"if")) - i32::from(name.starts_with(b"endif"));
            }
            return Some(Self::Directive {
                is_inside: depth > 0,
            });
        }
        // An attribute isn't long.
        const LONGEST: usize = 400;
        let near = &before[before.len().saturating_sub(LONGEST)..];
        let mut depth = 0;
        for at in (0..near.len()).rev() {
            match near[at] {
                b')' | b']' => depth += 1,
                b'(' | b'[' if depth > 0 => depth -= 1,
                b';' | b'{' | b'}' => return None,
                open @ (b'(' | b'[') => {
                    let start = near[..at].trim_ascii_end();
                    if open == b'[' {
                        let is_there = start.last() == Some(&b'[');
                        return is_there.then_some(Self::Attribute { is_standard: true });
                    }
                    let start = start.strip_suffix(b"(")?.trim_ascii_end();
                    let is_there =
                        start.ends_with(b"__attribute__") || start.ends_with(b"__attribute");
                    return is_there.then_some(Self::Attribute { is_standard: false });
                }
                _ => {}
            }
        }
        None
    }
}
