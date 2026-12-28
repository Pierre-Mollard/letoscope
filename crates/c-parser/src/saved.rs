//! Writes what was read as bytes, and reads it back: a big project then starts quickly the second time.
//!
//! The bytes are only for the same version of the program: nothing in them says what they are.

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hash};
use std::sync::Arc;

/// What can be written and read back.
pub trait Saved: Sized {
    fn save(&self, out: &mut Vec<u8>);

    /// Takes its bytes at the start of `from`. `None` when they can't be right.
    fn load(from: &mut &[u8]) -> Option<Self>;
}

/// Writes all the fields of a structure, in order. A forgotten field is an error of the compiler.
#[macro_export]
macro_rules! saved_struct {
    ($name:ident $(<$($life:lifetime),*>)? { $($field:ident),* $(,)? }) => {
        impl $crate::Saved for $name {
            fn save(&self, out: &mut Vec<u8>) {
                let Self { $($field),* } = self;
                $($crate::Saved::save($field, out);)*
            }

            fn load(from: &mut &[u8]) -> Option<Self> {
                $(let $field = $crate::Saved::load(from)?;)*
                Some(Self { $($field),* })
            }
        }
    };
}

/// The same for an enum. Each case has at most a few values, that get a name here.
#[macro_export]
macro_rules! saved_enum {
    ($name:ident { $($case:ident $(($($value:ident),*))? = $number:literal),* $(,)? }) => {
        impl $crate::Saved for $name {
            fn save(&self, out: &mut Vec<u8>) {
                match self {
                    $(Self::$case $(($($value),*))? => {
                        out.push($number);
                        $($($crate::Saved::save($value, out);)*)?
                    })*
                }
            }

            fn load(from: &mut &[u8]) -> Option<Self> {
                match <u8 as $crate::Saved>::load(from)? {
                    $($number => {
                        $($(let $value = $crate::Saved::load(from)?;)*)?
                        Some(Self::$case $(($($value),*))?)
                    })*
                    _ => None,
                }
            }
        }
    };
}

impl Saved for u8 {
    fn save(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        let (first, rest) = from.split_first()?;
        *from = rest;
        Some(*first)
    }
}

impl Saved for bool {
    fn save(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        match u8::load(from)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

/// Seven bits in each byte, the lowest ones first: most numbers are small.
impl Saved for u64 {
    #[inline]
    fn save(&self, out: &mut Vec<u8>) {
        let mut left = *self;
        while left >= 0x80 {
            out.push(left as u8 | 0x80);
            left >>= 7;
        }
        out.push(left as u8);
    }

    #[inline]
    fn load(from: &mut &[u8]) -> Option<Self> {
        let mut found = 0;
        for (at, byte) in from.iter().enumerate().take(10) {
            found |= u64::from(byte & 0x7f) << (7 * at);
            if byte & 0x80 == 0 {
                *from = &from[at + 1..];
                return Some(found);
            }
        }
        None
    }
}

macro_rules! numbers {
    ($($kind:ty)*) => {
        $(impl Saved for $kind {
            #[inline]
            fn save(&self, out: &mut Vec<u8>) {
                (*self as u64).save(out);
            }

            #[inline]
            fn load(from: &mut &[u8]) -> Option<Self> {
                u64::load(from)?.try_into().ok()
            }
        })*
    };
}

numbers!(u16 u32 usize);

/// Takes some bytes, after their number.
fn bytes<'b>(from: &mut &'b [u8]) -> Option<&'b [u8]> {
    let count = usize::load(from)?;
    let (found, rest) = from.split_at_checked(count)?;
    *from = rest;
    Some(found)
}

impl Saved for Box<[u8]> {
    fn save(&self, out: &mut Vec<u8>) {
        self.len().save(out);
        out.extend_from_slice(self);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        bytes(from).map(Into::into)
    }
}

impl Saved for String {
    fn save(&self, out: &mut Vec<u8>) {
        self.len().save(out);
        out.extend_from_slice(self.as_bytes());
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        std::str::from_utf8(bytes(from)?).ok().map(Into::into)
    }
}

impl Saved for Box<str> {
    fn save(&self, out: &mut Vec<u8>) {
        self.len().save(out);
        out.extend_from_slice(self.as_bytes());
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        std::str::from_utf8(bytes(from)?).ok().map(Into::into)
    }
}

impl<T: Saved> Saved for Box<T> {
    fn save(&self, out: &mut Vec<u8>) {
        T::save(self, out);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        T::load(from).map(Self::new)
    }
}

impl<T: Saved> Saved for Option<T> {
    fn save(&self, out: &mut Vec<u8>) {
        self.is_some().save(out);
        self.iter().for_each(|inner| inner.save(out));
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        match bool::load(from)? {
            true => T::load(from).map(Some),
            false => Some(None),
        }
    }
}

impl<T: Saved> Saved for Vec<T> {
    fn save(&self, out: &mut Vec<u8>) {
        self.len().save(out);
        self.iter().for_each(|one| one.save(out));
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        let count = usize::load(from)?;
        // Each one has at least a byte: a wrong number doesn't take all the memory.
        if count > from.len() {
            return None;
        }
        let mut found = Self::with_capacity(count);
        for _ in 0..count {
            found.push(T::load(from)?);
        }
        Some(found)
    }
}

impl<T: Saved + Clone> Saved for Arc<[T]> {
    fn save(&self, out: &mut Vec<u8>) {
        self.len().save(out);
        self.iter().for_each(|one| one.save(out));
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        Vec::load(from).map(Into::into)
    }
}

impl<A: Saved, B: Saved> Saved for (A, B) {
    fn save(&self, out: &mut Vec<u8>) {
        self.0.save(out);
        self.1.save(out);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        Some((A::load(from)?, B::load(from)?))
    }
}

impl<K: Saved + Ord, V: Saved> Saved for BTreeMap<K, V> {
    fn save(&self, out: &mut Vec<u8>) {
        self.len().save(out);
        for (key, value) in self {
            key.save(out);
            value.save(out);
        }
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        Vec::<(K, V)>::load(from).map(|list| list.into_iter().collect())
    }
}

impl<K: Saved + Eq + Hash, V: Saved, S: BuildHasher + Default> Saved
    for std::collections::HashMap<K, V, S>
{
    fn save(&self, out: &mut Vec<u8>) {
        self.len().save(out);
        for (key, value) in self {
            key.save(out);
            value.save(out);
        }
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        let count = usize::load(from)?;
        if count > from.len() {
            return None;
        }
        let mut found = Self::with_capacity_and_hasher(count, S::default());
        for _ in 0..count {
            found.insert(K::load(from)?, V::load(from)?);
        }
        Some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Condition;

    fn again<T: Saved + PartialEq + std::fmt::Debug>(one: &T) {
        let mut out = Vec::new();
        one.save(&mut out);
        let mut from = &out[..];
        assert_eq!(T::load(&mut from).as_ref(), Some(one));
        assert!(from.is_empty());
        // Nothing crashes when the end is missing.
        for end in 0..out.len() {
            assert_ne!(T::load(&mut &out[..end]).as_ref(), Some(one));
        }
    }

    #[test]
    fn values() {
        for number in [0, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            again(&number);
        }
        again(&(7u16, String::from("é")));
        again(&vec![Some(Box::<str>::from("a")), None]);
        again(&BTreeMap::from([(1u32, true), (2, false)]));
        let test = Condition::Not(Box::new(Condition::Test("A > 1".into())));
        again(&Condition::All(vec![Condition::Defined("B".into()), test]));
    }

    #[test]
    fn wrong_bytes() {
        assert_eq!(u16::load(&mut &[0xff, 0xff, 0x7f][..]), None);
        assert_eq!(bool::load(&mut &[2][..]), None);
        assert_eq!(Vec::<u8>::load(&mut &[0xff, 0xff, 0xff, 0x7f][..]), None);
        assert_eq!(String::load(&mut &[1, 0xff][..]), None);
        assert_eq!(u64::load(&mut &[0xff; 20][..]), None);
    }
}
