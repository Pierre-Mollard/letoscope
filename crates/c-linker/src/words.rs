//! The words of a text, without reading the language.

use std::ops::Range;

pub fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// The word that starts at an offset.
pub fn word_at(code: &[u8], start: usize) -> Range<usize> {
    let rest = code.get(start..).unwrap_or_default();
    let length = rest.iter().take_while(|&&byte| is_letter(byte)).count();
    start..start + length
}

/// Where the word that ends at an offset starts.
pub fn word_start(code: &[u8], end: usize) -> usize {
    let before = code.get(..end).unwrap_or_default().iter().rev();
    end - before.take_while(|&&byte| is_letter(byte)).count()
}

/// The word at an offset, or just before it.
pub fn word_around(code: &[u8], offset: usize) -> Option<Range<usize>> {
    let is_word = |at: &usize| code.get(*at).is_some_and(|&byte| is_letter(byte));
    let at = [Some(offset), offset.checked_sub(1)]
        .into_iter()
        .flatten()
        .find(is_word)?;
    let before = code[..at]
        .iter()
        .rev()
        .take_while(|&&byte| is_letter(byte))
        .count();
    Some(word_at(code, at - before))
}

/// The words of a text, also those of the comments.
pub fn all_words(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut at = 0;
    std::iter::from_fn(move || {
        at += text[at..].iter().position(|&byte| is_letter(byte))?;
        let word = word_at(text, at);
        at = word.end;
        Some(&text[word])
    })
}

/// The bracket that the last one of a text closes.
pub fn open_before(text: &[u8]) -> Option<usize> {
    let mut depth = 0;
    for (at, byte) in text.iter().enumerate().rev() {
        match byte {
            b')' | b']' => depth += 1,
            b'(' | b'[' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            b';' | b'{' | b'}' => return None,
            _ => {}
        }
    }
    None
}

/// Where a whole word is.
pub fn words<'t>(text: &'t [u8], word: &'t [u8]) -> impl Iterator<Item = Range<usize>> + 't {
    let is_letter =
        |byte: Option<&u8>| byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    let mut from = 0;
    std::iter::from_fn(move || {
        while let Some(at) = find(text.get(from..)?, word) {
            let (start, end) = (from + at, from + at + word.len());
            from = end;
            if !is_letter(text[..start].last()) && !is_letter(text.get(end)) {
                return Some(start..end);
            }
        }
        None
    })
}

pub fn find(text: &[u8], word: &[u8]) -> Option<usize> {
    let first = word.first()?;
    let mut from = 0;
    while let Some(at) = text[from..].iter().position(|byte| byte == first) {
        if text[from + at..].starts_with(word) {
            return Some(from + at);
        }
        from += at + 1;
    }
    None
}
