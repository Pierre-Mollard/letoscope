//! What a type takes on a processor.

use c_linker::GivenBuild;
use c_linker::system::value as in_system;
use c_parser::Condition;

/// The sizes that the compiler uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub bits: u8,
    /// Where a number of 8 bytes can start: 4 for the old PCs.
    pub long_long: u64,
}

/// A type of numbers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Number {
    pub size: u64,
    pub align: u64,
    pub is_unsigned: bool,
    pub is_float: bool,
    pub word: Word,
}

/// How a number is written: two types of the same size are not the same for a compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Word {
    /// Only its size is known: `int64_t` is a `long` on some computers, and a `long long` on others.
    Fixed,
    Int,
    Long,
    LongLong,
    /// `size_t`: as large as a pointer.
    Pointer,
    /// Everything can go in it: it only asks whether it is zero.
    Bool,
    /// Several numbers together, for the processors that work on them at once.
    Vector,
}

/// Two numbers that work in the same way are the same, whatever their name.
impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        let key = |one: &Self| (one.size, one.align, one.is_unsigned, one.is_float);
        key(self) == key(other)
    }
}

impl Eq for Number {}

pub(crate) const INT: Number = Number::new(4, false).written(Word::Int);

impl Number {
    pub const fn new(size: u64, is_unsigned: bool) -> Self {
        Self {
            size,
            align: size,
            is_unsigned,
            is_float: false,
            word: Word::Fixed,
        }
    }

    pub const fn written(self, word: Word) -> Self {
        Self { word, ..self }
    }
}

impl Target {
    pub const BITS_64: Self = Self {
        bits: 64,
        long_long: 8,
    };
    pub const BITS_32: Self = Self {
        bits: 32,
        long_long: 8,
    };
    pub const OLD_PC: Self = Self {
        bits: 32,
        long_long: 4,
    };

    /// The processors to look at: the one of the selected build, or else both kinds.
    pub fn all(build: Option<&GivenBuild>) -> Vec<Self> {
        let build = build.and_then(|build| Some((build, build.bits?)));
        let Some((build, bits)) = build else {
            return vec![Self::BITS_64, Self::BITS_32];
        };
        let is_x86 = build.macros.contains_key("__i386__")
            || build
                .options
                .get("SRCARCH")
                .is_some_and(|arch| &**arch == "x86");
        vec![match bits {
            64 => Self::BITS_64,
            _ if is_x86 => Self::OLD_PC,
            _ => Self::BITS_32,
        }]
    }

    pub fn pointer(self) -> u64 {
        u64::from(self.bits) / 8
    }

    pub fn integer(self, size: u64, is_unsigned: bool) -> Number {
        Number {
            align: if size == 8 { self.long_long } else { size },
            ..Number::new(size, is_unsigned)
        }
    }

    pub fn long(self, is_unsigned: bool) -> Number {
        self.integer(self.pointer(), is_unsigned)
            .written(Word::Pointer)
    }

    /// The types that the standard gives. The headers of this computer only say their size for its own processor.
    pub fn standard(self, name: &str) -> Option<Number> {
        // `__INT32_TYPE__` is what the compiler gives to the headers.
        let own = name
            .strip_prefix("__")
            .and_then(|name| name.strip_suffix("_TYPE__"));
        let own = own.map(|name| name.to_ascii_lowercase() + "_t");
        let name = own.as_deref().unwrap_or(name);
        let is_unsigned = name.starts_with('u') || name == "size_t";
        Some(match name {
            "size_t" | "ssize_t" | "ptrdiff_t" | "intptr_t" | "uintptr_t" => self.long(is_unsigned),
            "wchar_t" => INT,
            "bool" | "_Bool" => Number::new(1, true).written(Word::Bool),
            _ => {
                let rest = name.strip_prefix('u').unwrap_or(name).strip_prefix("int")?;
                let rest = rest.strip_prefix("_least").unwrap_or(rest);
                match rest {
                    "8_t" | "16_t" | "32_t" | "64_t" => {
                        let bits: u64 = rest.trim_end_matches("_t").parse().ok()?;
                        self.integer(bits / 8, is_unsigned)
                    }
                    "max_t" => self.integer(8, is_unsigned),
                    _ => return None,
                }
            }
        })
    }

    /// Whether some code is there on this processor. `None` when it depends on something else.
    pub fn value(self, when: &Condition, is_system: bool) -> Option<bool> {
        let is_64 = self.bits == 64;
        let known = match when {
            Condition::Defined(name) => match &**name {
                "CONFIG_64BIT" | "__LP64__" | "_LP64" => Some(is_64),
                "CONFIG_32BIT" | "__ILP32__" => Some(!is_64),
                // The headers of the system are those of this computer.
                "__x86_64__" if is_system => Some(std::env::consts::ARCH == "x86_64"),
                "__i386__" if is_system => Some(false),
                // Nearly all the processors of today.
                "__LITTLE_ENDIAN" | "__LITTLE_ENDIAN_BITFIELD" => Some(true),
                "__BIG_ENDIAN" | "__BIG_ENDIAN_BITFIELD" => Some(false),
                _ => None,
            },
            Condition::Test(test) => self.test(test),
            _ => None,
        };
        let known = known.or_else(|| in_system(when));
        known.or_else(|| {
            let mut parts = match when {
                Condition::Not(inside) => {
                    return self.value(inside, is_system).map(|value| !value);
                }
                Condition::All(parts) | Condition::Any(parts) => {
                    parts.iter().map(|part| self.value(part, is_system))
                }
                _ => return None,
            };
            let is_any = matches!(when, Condition::Any(_));
            if parts.clone().any(|value| value == Some(is_any)) {
                return Some(is_any);
            }
            parts.all(|value| value.is_some()).then_some(!is_any)
        })
    }

    /// `BITS_PER_LONG == 64`, or `SIZE_MAX == UINT64_MAX`
    fn test(self, test: &str) -> Option<bool> {
        let mut words = test.split(' ');
        let (Some(name), Some(operator), Some(other), None) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            return None;
        };
        let bits = match name {
            "BITS_PER_LONG" | "__BITS_PER_LONG" | "__WORDSIZE" => other.parse().ok()?,
            "SIZE_MAX" | "UINTPTR_MAX" | "ULONG_MAX" => {
                match other.trim_end_matches(['u', 'l', 'U', 'L']) {
                    "UINT64_MAX" | "0xffffffffffffffff" | "0xFFFFFFFFFFFFFFFF" => 64,
                    "UINT32_MAX" | "0xffffffff" | "0xFFFFFFFF" => 32,
                    _ => return None,
                }
            }
            _ => return None,
        };
        Some(match operator {
            "==" => self.bits == bits,
            "!=" => self.bits != bits,
            ">" => self.bits > bits,
            "<" => self.bits < bits,
            ">=" => self.bits >= bits,
            "<=" => self.bits <= bits,
            _ => return None,
        })
    }
}
