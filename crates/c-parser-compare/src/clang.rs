//! The few functions of libclang that are needed.
//!
//! The library is loaded when the program runs, so that building letoscope never needs clang.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::{null, null_mut};

const LIBRARIES: &[&str] = &[
    "libclang.so",
    "libclang.so.1",
    "libclang-18.so.18",
    "libclang-18.so.1",
];

unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

const RTLD_NOW: c_int = 2;

type Handle = *mut c_void;

/// A node of the tree that clang builds. Defined by libclang, like the three types after it.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawCursor {
    kind: c_int,
    data: c_int,
    pointers: [*const c_void; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawLocation {
    pointers: [*const c_void; 2],
    data: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawRange {
    pointers: [*const c_void; 2],
    start: c_uint,
    end: c_uint,
}

#[repr(C)]
struct RawRanges {
    count: c_uint,
    ranges: *const RawRange,
}

#[repr(C)]
struct RawString {
    data: *const c_void,
    flags: c_uint,
}

type Visitor = extern "C" fn(RawCursor, RawCursor, Handle) -> c_int;
type InclusionVisitor = extern "C" fn(Handle, *const RawLocation, c_uint, Handle);

macro_rules! functions {
    ($($name:ident: fn($($argument:ty),*) $(-> $result:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Functions {
            $($name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)*
        }

        impl Functions {
            fn load(library: Handle) -> Result<Self, String> {
                Ok(Self {
                    $($name: {
                        let name = concat!("clang_", stringify!($name), "\0");
                        // SAFETY: the name ends with a zero.
                        let function = unsafe { dlsym(library, name.as_ptr().cast()) };
                        if function.is_null() {
                            return Err(format!("libclang has no function {name}"));
                        }
                        // SAFETY: the types are those of the headers of libclang.
                        unsafe { std::mem::transmute::<
                            Handle,
                            unsafe extern "C" fn($($argument),*) $(-> $result)?,
                        >(function) }
                    },)*
                })
            }
        }
    };
}

functions! {
    getCString: fn(RawString) -> *const c_char;
    disposeString: fn(RawString);
    createIndex: fn(c_int, c_int) -> Handle;
    disposeIndex: fn(Handle);
    parseTranslationUnit2FullArgv: fn(
        Handle, *const c_char, *const *const c_char, c_int, *const c_void, c_uint, c_uint,
        *mut Handle
    ) -> c_int;
    disposeTranslationUnit: fn(Handle);
    getTranslationUnitCursor: fn(Handle) -> RawCursor;
    getNumDiagnostics: fn(Handle) -> c_uint;
    getDiagnostic: fn(Handle, c_uint) -> Handle;
    disposeDiagnostic: fn(Handle);
    getDiagnosticSeverity: fn(Handle) -> c_int;
    getDiagnosticSpelling: fn(Handle) -> RawString;
    visitChildren: fn(RawCursor, Visitor, Handle) -> c_uint;
    getCursorLocation: fn(RawCursor) -> RawLocation;
    getCursorExtent: fn(RawCursor) -> RawRange;
    getRangeStart: fn(RawRange) -> RawLocation;
    getRangeEnd: fn(RawRange) -> RawLocation;
    getFileLocation: fn(RawLocation, *mut Handle, *mut c_uint, *mut c_uint, *mut c_uint);
    File_tryGetRealPathName: fn(Handle) -> RawString;
    getCursorSpelling: fn(RawCursor) -> RawString;
    getCursorReferenced: fn(RawCursor) -> RawCursor;
    getCursorDefinition: fn(RawCursor) -> RawCursor;
    getCursorLexicalParent: fn(RawCursor) -> RawCursor;
    getCursorLinkage: fn(RawCursor) -> c_int;
    Cursor_getStorageClass: fn(RawCursor) -> c_int;
    Cursor_isMacroFunctionLike: fn(RawCursor) -> c_uint;
    isCursorDefinition: fn(RawCursor) -> c_uint;
    getInclusions: fn(Handle, InclusionVisitor, Handle);
    getSkippedRanges: fn(Handle, Handle) -> *mut RawRanges;
    disposeSourceRangeList: fn(*mut RawRanges);
    CompilationDatabase_fromDirectory: fn(*const c_char, *mut c_int) -> Handle;
    CompilationDatabase_dispose: fn(Handle);
    CompilationDatabase_getAllCompileCommands: fn(Handle) -> Handle;
    CompileCommands_dispose: fn(Handle);
    CompileCommands_getSize: fn(Handle) -> c_uint;
    CompileCommands_getCommand: fn(Handle, c_uint) -> Handle;
    CompileCommand_getDirectory: fn(Handle) -> RawString;
    CompileCommand_getFilename: fn(Handle) -> RawString;
    CompileCommand_getNumArgs: fn(Handle) -> c_uint;
    CompileCommand_getArg: fn(Handle, c_uint) -> RawString;
}

pub struct Clang(Functions);

/// How one file is compiled.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Command {
    pub file: String,
    pub directory: String,
    /// The compiler is the first one.
    pub arguments: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Struct,
    Union,
    Enum,
    EnumValue,
    Function,
    Variable,
    Parameter,
    Typedef,
    /// The name of a type.
    TypeUse,
    /// The name of a variable, a function or a value of an enum.
    NameUse,
    /// `a->b`
    FieldUse,
    Call,
    /// `a ? b : c`
    Choice,
    MacroUse,
    MacroDefinition,
    File,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Looks at the next cursor, without the content of this one.
    Skip = 1,
    Enter = 2,
}

/// One file with everything it includes, as clang reads it.
pub struct Unit<'c> {
    clang: &'c Clang,
    index: Handle,
    unit: Handle,
}

#[derive(Clone, Copy)]
pub struct Cursor<'u> {
    clang: &'u Clang,
    raw: RawCursor,
}

/// Names a file inside a unit.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId<'u>(Handle, PhantomData<&'u ()>);

#[derive(Clone, Copy)]
pub struct Place<'u> {
    pub file: FileId<'u>,
    pub offset: usize,
}

impl Clang {
    pub fn load() -> Result<Self, String> {
        for name in LIBRARIES {
            let name = CString::new(*name).expect("no zero in the names");
            // SAFETY: the name ends with a zero.
            let library = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
            if !library.is_null() {
                return Functions::load(library).map(Self);
            }
        }
        Err("libclang is not installed (looked for libclang.so and libclang-18.so)".into())
    }

    fn string(&self, raw: RawString) -> String {
        // SAFETY: the string comes from libclang, and is released once.
        unsafe {
            let text = (self.0.getCString)(RawString { ..raw });
            let text = if text.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            };
            (self.0.disposeString)(raw);
            text
        }
    }

    /// Reads the `compile_commands.json` of a folder.
    pub fn commands(&self, folder: &Path) -> Result<Vec<Command>, String> {
        let path = CString::new(folder.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let api = &self.0;
        let mut error = 0;
        let mut found = Vec::new();
        // SAFETY: each object is used before it is released.
        unsafe {
            let database = (api.CompilationDatabase_fromDirectory)(path.as_ptr(), &mut error);
            if error != 0 || database.is_null() {
                return Err(format!(
                    "no valid compile_commands.json in {}",
                    folder.display()
                ));
            }
            let commands = (api.CompilationDatabase_getAllCompileCommands)(database);
            for number in 0..(api.CompileCommands_getSize)(commands) {
                let command = (api.CompileCommands_getCommand)(commands, number);
                let arguments = (0..(api.CompileCommand_getNumArgs)(command))
                    .map(|at| self.string((api.CompileCommand_getArg)(command, at)));
                found.push(Command {
                    arguments: arguments.collect(),
                    file: self.string((api.CompileCommand_getFilename)(command)),
                    directory: self.string((api.CompileCommand_getDirectory)(command)),
                });
            }
            (api.CompileCommands_dispose)(commands);
            (api.CompilationDatabase_dispose)(database);
        }
        Ok(found)
    }

    /// Reads a file as its command says. Gives the first error when it doesn't compile.
    pub fn read(&self, command: &Command) -> Result<Unit<'_>, String> {
        const RECORD_MACROS: c_uint = 1;
        const ERROR: c_int = 3;
        let mut arguments = command.arguments.clone();
        // The threads share the current folder, so it can't be changed.
        arguments.insert(1, format!("-working-directory={}", command.directory));
        let arguments: Vec<_> = arguments
            .into_iter()
            .map(|argument| CString::new(argument).expect("no zero in the arguments"))
            .collect();
        let pointers: Vec<_> = arguments.iter().map(|argument| argument.as_ptr()).collect();
        let api = &self.0;
        // SAFETY: the arguments live until the end of the call. `Unit` releases the rest.
        unsafe {
            let mut unit = Unit {
                clang: self,
                index: (api.createIndex)(0, 0),
                unit: null_mut(),
            };
            let error = (api.parseTranslationUnit2FullArgv)(
                unit.index,
                null(),
                pointers.as_ptr(),
                pointers.len() as c_int,
                null(),
                0,
                RECORD_MACROS,
                &mut unit.unit,
            );
            if error != 0 || unit.unit.is_null() {
                return Err(format!("clang stopped with the error {error}"));
            }
            for number in 0..(api.getNumDiagnostics)(unit.unit) {
                let diagnostic = (api.getDiagnostic)(unit.unit, number);
                let severity = (api.getDiagnosticSeverity)(diagnostic);
                let text = self.string((api.getDiagnosticSpelling)(diagnostic));
                (api.disposeDiagnostic)(diagnostic);
                if severity >= ERROR {
                    return Err(text);
                }
            }
            Ok(unit)
        }
    }

    fn place<'u>(&'u self, location: RawLocation) -> Option<Place<'u>> {
        let (mut file, mut offset) = (null_mut(), 0);
        // SAFETY: libclang accepts null pointers for what isn't wanted.
        unsafe {
            (self.0.getFileLocation)(location, &mut file, null_mut(), null_mut(), &mut offset);
        }
        (!file.is_null()).then_some(Place {
            file: FileId(file, PhantomData),
            offset: offset as usize,
        })
    }

    fn range(&self, range: RawRange) -> Option<(Place<'_>, usize)> {
        // SAFETY: the range comes from libclang.
        let (start, end) = unsafe { ((self.0.getRangeStart)(range), (self.0.getRangeEnd)(range)) };
        let start = self.place(start)?;
        let end = self.place(end)?;
        (start.file == end.file).then_some((start, end.offset))
    }
}

impl Drop for Unit<'_> {
    fn drop(&mut self) {
        // SAFETY: created by `Clang::read`, and released only here.
        unsafe {
            if !self.unit.is_null() {
                (self.clang.0.disposeTranslationUnit)(self.unit);
            }
            (self.clang.0.disposeIndex)(self.index);
        }
    }
}

impl Unit<'_> {
    pub fn cursor(&self) -> Cursor<'_> {
        Cursor {
            clang: self.clang,
            // SAFETY: the unit is valid.
            raw: unsafe { (self.clang.0.getTranslationUnitCursor)(self.unit) },
        }
    }

    /// The real path of a file.
    pub fn path(&self, file: FileId) -> String {
        // SAFETY: the file belongs to a unit that still exists.
        let path = unsafe { (self.clang.0.File_tryGetRealPathName)(file.0) };
        self.clang.string(path)
    }

    /// The file itself, and all those it includes. True for the file itself.
    pub fn files(&self) -> HashMap<FileId<'_>, bool> {
        extern "C" fn add(file: Handle, _: *const RawLocation, depth: c_uint, files: Handle) {
            // SAFETY: the pointer is the one given below.
            let files = unsafe { &mut *files.cast::<HashMap<FileId, bool>>() };
            *files.entry(FileId(file, PhantomData)).or_default() |= depth == 0;
        }
        let mut files: HashMap<FileId, bool> = HashMap::new();
        // SAFETY: `files` outlives the call.
        unsafe { (self.clang.0.getInclusions)(self.unit, add, (&raw mut files).cast()) };
        files
    }

    /// The files that are included, each with the `#include`s that lead to it, the closest first.
    /// `None` for an option of the compiler. For `c-linker-compare`.
    #[allow(dead_code)]
    pub fn inclusions(&self) -> Vec<Inclusion<'_>> {
        struct Found<'u> {
            clang: &'u Clang,
            list: Vec<Inclusion<'u>>,
        }
        extern "C" fn add(file: Handle, stack: *const RawLocation, depth: c_uint, data: Handle) {
            if depth == 0 {
                return;
            }
            // SAFETY: the pointer is the one given below, and the stack has this length.
            let (found, stack) = unsafe {
                let stack = std::slice::from_raw_parts(stack, depth as usize);
                (&mut *data.cast::<Found>(), stack)
            };
            let clang = found.clang;
            let places = stack.iter().map(|&location| clang.place(location));
            let inclusion = (FileId(file, PhantomData), places.collect());
            found.list.push(inclusion);
        }
        let mut found = Found {
            clang: self.clang,
            list: Vec::new(),
        };
        // SAFETY: `found` outlives the call.
        unsafe { (self.clang.0.getInclusions)(self.unit, add, (&raw mut found).cast()) };
        found.list
    }

    /// The parts of a file that are not compiled, because of an `#if`.
    pub fn skipped(&self, file: FileId) -> Vec<(usize, usize)> {
        let api = &self.clang.0;
        // SAFETY: the list is released after its last use.
        unsafe {
            let list = (api.getSkippedRanges)(self.unit, file.0);
            if list.is_null() {
                return Vec::new();
            }
            let count = (*list).count as usize;
            let ranges = if count == 0 {
                &[]
            } else {
                std::slice::from_raw_parts((*list).ranges, count)
            };
            let skipped = ranges
                .iter()
                .filter_map(|&range| self.clang.range(range))
                .map(|(start, end)| (start.offset, end))
                .collect();
            (api.disposeSourceRangeList)(list);
            skipped
        }
    }
}

/// A file, and the `#include`s that lead to it.
pub type Inclusion<'u> = (FileId<'u>, Vec<Option<Place<'u>>>);

struct Visit<'v, 'u> {
    clang: &'u Clang,
    look: &'v mut dyn FnMut(Cursor<'u>) -> Next,
}

extern "C" fn visit(cursor: RawCursor, _: RawCursor, data: Handle) -> c_int {
    // SAFETY: the pointer is the one given by `Cursor::visit`.
    let visit = unsafe { &mut *data.cast::<Visit>() };
    let cursor = Cursor {
        clang: visit.clang,
        raw: cursor,
    };
    (visit.look)(cursor) as c_int
}

impl<'u> Cursor<'u> {
    /// Looks at everything below, in the order of the code.
    pub fn visit(self, look: &mut dyn FnMut(Cursor<'u>) -> Next) {
        let mut data = Visit {
            clang: self.clang,
            look,
        };
        // SAFETY: `data` outlives the call.
        unsafe { (self.clang.0.visitChildren)(self.raw, visit, (&raw mut data).cast()) };
    }

    fn with(self, raw: RawCursor) -> Self {
        Self { raw, ..self }
    }

    pub fn first_child(self) -> Option<Self> {
        let mut first = None;
        self.visit(&mut |child| {
            first.get_or_insert(child);
            Next::Skip
        });
        first
    }

    pub fn kind(self) -> Kind {
        // The numbers of `CXCursorKind`.
        match self.raw.kind {
            2 => Kind::Struct,
            3 => Kind::Union,
            5 => Kind::Enum,
            7 => Kind::EnumValue,
            8 => Kind::Function,
            9 => Kind::Variable,
            10 => Kind::Parameter,
            20 => Kind::Typedef,
            43 => Kind::TypeUse,
            101 => Kind::NameUse,
            102 => Kind::FieldUse,
            103 => Kind::Call,
            116 => Kind::Choice,
            350 => Kind::File,
            501 => Kind::MacroDefinition,
            502 => Kind::MacroUse,
            _ => Kind::Other,
        }
    }

    /// Where it is written: for the argument of a macro, the argument itself. For what comes from
    /// the definition of a macro, the place where the macro is used.
    pub fn place(self) -> Option<Place<'u>> {
        // SAFETY: the cursor is valid.
        let location = unsafe { (self.clang.0.getCursorLocation)(self.raw) };
        self.clang.place(location)
    }

    /// Offset of the end.
    pub fn end(self) -> Option<usize> {
        // SAFETY: the cursor is valid.
        let range = unsafe { (self.clang.0.getCursorExtent)(self.raw) };
        self.clang.range(range).map(|(_, end)| end)
    }

    pub fn name(self) -> String {
        // SAFETY: the cursor is valid.
        let name = self
            .clang
            .string(unsafe { (self.clang.0.getCursorSpelling)(self.raw) });
        // The name of a type use starts with `struct `.
        match name.rsplit_once(' ') {
            Some((_, name)) => name.into(),
            None => name,
        }
    }

    pub fn referenced(self) -> Self {
        // SAFETY: the cursor is valid.
        self.with(unsafe { (self.clang.0.getCursorReferenced)(self.raw) })
    }

    /// The definition of what is declared here, when clang sees it. For `c-linker-compare`.
    #[allow(dead_code)]
    pub fn definition(self) -> Option<Self> {
        // SAFETY: the cursor is valid. The result can be a null cursor, which has no place.
        let definition = self.with(unsafe { (self.clang.0.getCursorDefinition)(self.raw) });
        definition.place().map(|_| definition)
    }

    /// Declared inside a function.
    pub fn is_in_function(self) -> bool {
        self.function().is_some()
    }

    /// The function that contains this declaration.
    pub fn function(self) -> Option<Self> {
        let mut around = self;
        // Nobody nests more types than this.
        for _ in 0..100 {
            // SAFETY: the cursor is valid. The result can be a null cursor, of another kind.
            around = around.with(unsafe { (self.clang.0.getCursorLexicalParent)(around.raw) });
            match around.kind() {
                Kind::Function => return Some(around),
                Kind::Struct | Kind::Union | Kind::Enum => {}
                _ => return None,
            }
        }
        None
    }

    /// A parameter, or a variable that only exists in its function.
    pub fn has_no_linkage(self) -> bool {
        // SAFETY: the cursor is valid.
        unsafe { (self.clang.0.getCursorLinkage)(self.raw) <= 1 }
    }

    pub fn is_static(self) -> bool {
        self.storage() == 3
    }

    pub fn is_extern(self) -> bool {
        self.storage() == 2
    }

    fn storage(self) -> c_int {
        // SAFETY: the cursor is valid.
        unsafe { (self.clang.0.Cursor_getStorageClass)(self.raw) }
    }

    /// `#define a(b) c`
    pub fn is_function_like(self) -> bool {
        // SAFETY: the cursor is valid.
        unsafe { (self.clang.0.Cursor_isMacroFunctionLike)(self.raw) != 0 }
    }

    pub fn is_definition(self) -> bool {
        // SAFETY: the cursor is valid.
        unsafe { (self.clang.0.isCursorDefinition)(self.raw) != 0 }
    }
}
