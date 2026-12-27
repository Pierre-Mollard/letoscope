//! How well a name is the one that the user is typing.

/// The letters that were typed.
pub struct Typed {
    text: String,
    lower: Vec<u8>,
    has_upper: bool,
}

/// Longer names are not compared further.
const LONGEST: usize = 64;

impl Typed {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            lower: text.to_ascii_lowercase().into_bytes(),
            has_upper: text.bytes().any(|byte| byte.is_ascii_uppercase()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// Whether a name starts with the letters, small or capital.
    pub fn is_start_of(&self, name: &str) -> bool {
        let start = name.as_bytes().get(..self.lower.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(&self.lower))
    }

    pub fn starts_with(&self, start: &str) -> bool {
        self.text.starts_with(start)
    }

    /// From 0 to 1. `None` when it is another name. Each letter continues the last one, or starts a part of the name:
    /// `mli` is `mutex_lock_io`, and `mulo` is `mutex_lock`.
    pub fn quality(&self, name: &str) -> Option<f32> {
        if self.is_empty() {
            return Some(1.0);
        }
        let bytes = name.as_bytes();
        if bytes.len() < self.lower.len() {
            return None;
        }
        let start = &bytes[..self.lower.len()];
        if start.eq_ignore_ascii_case(&self.lower) {
            // `size` is probably not `SIZE_MAX`.
            let is_same = start == self.text.as_bytes();
            return Some(match (is_same, self.has_upper) {
                (true, _) => 1.0,
                (false, false) => 0.7,
                (false, true) => 0.2,
            });
        }
        let jumps = self.in_parts(bytes)?;
        Some(0.5 / (1.0 + 0.5 * f32::from(jumps)))
    }

    /// The least number of parts that are left before the end of the letters. When they don't begin with the name, it
    /// counts for three.
    fn in_parts(&self, name: &[u8]) -> Option<u8> {
        const NOWHERE: u8 = u8::MAX;
        let name = &name[..name.len().min(LONGEST)];
        // Most names don't even have the letters: this is done for all those of the project.
        // `LL` is not `lookupLink`, but `ll` is.
        let is_same = |byte: u8, letter: u8| {
            byte == letter || letter.is_ascii_lowercase() && byte.to_ascii_lowercase() == letter
        };
        let mut left = self.text.as_bytes();
        for byte in name {
            if let [letter, rest @ ..] = left
                && is_same(*byte, *letter)
            {
                left = rest;
            }
        }
        if !left.is_empty() {
            return None;
        }
        let is_start = |at: usize| {
            let byte = name[at];
            at.checked_sub(1)
                .map(|before| name[before])
                .is_none_or(|before| {
                    before == b'_' && byte != b'_'
                        || byte.is_ascii_uppercase() && !before.is_ascii_uppercase()
                        || byte.is_ascii_digit() && !before.is_ascii_digit()
                })
        };
        // For each place, the least number of jumps when the last letter is there.
        let mut known = [NOWHERE; LONGEST];
        for (number, letter) in self.text.bytes().enumerate() {
            let mut found = [NOWHERE; LONGEST];
            let mut before = NOWHERE;
            let mut best = NOWHERE;
            for at in 0..name.len() {
                if is_same(name[at], letter) {
                    let jump = match (number, is_start(at)) {
                        (0, true) if at == 0 => 0,
                        (0, true) => 3,
                        (0, false) | (_, false) => NOWHERE,
                        (_, true) => best.saturating_add(1),
                    };
                    found[at] = jump.min(before);
                }
                before = known[at];
                best = best.min(before);
            }
            known = found;
        }
        let best = known.into_iter().min().unwrap_or(NOWHERE);
        (best != NOWHERE).then_some(best)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let quality = |typed: &str, name: &str| Typed::new(typed).quality(name);
        for (typed, name) in [
            ("mu", "mutex_lock"),
            ("MU", "mutex_lock"),
            ("mli", "mutex_lock_io"),
            ("mulo", "mutex_lock"),
            ("lock", "mutex_lock"),
            ("cc", "createClient"),
            ("crcl", "createClient"),
            ("mL", "mutexLock"),
            ("u8", "u_int8"),
            ("", "anything"),
            ("aab", "a_aa_ab"),
        ] {
            assert!(quality(typed, name).is_some(), "{typed} {name}");
        }
        for (typed, name) in [
            ("mx", "mutex_lock"),
            ("ock", "mutex_lock"),
            ("mutexes", "mutex"),
            ("lm", "mutex_lock"),
            ("é", "e"),
            ("ML", "mutexLock"),
        ] {
            assert_eq!(quality(typed, name), None, "{typed} {name}");
        }
        let is_better = |typed: &str, one: &str, other: &str| {
            assert!(
                quality(typed, one) > quality(typed, other),
                "{typed} {one} {other}"
            );
        };
        is_better("size", "size_t", "SIZE_MAX");
        is_better("SIZE", "SIZE_MAX", "size_t");
        is_better("ml", "mlock", "mutex_lock");
        is_better("mulo", "mutex_lock", "m_u_lock");
        is_better("lo", "lock", "mutex_lock");
        is_better("mlo", "mutex_lock", "a_mutex_lock");
        // The first letter is the same, but the others are not after it.
        is_better("mli", "mutex_lock_io", "my_memory_mli_size");
    }
}
