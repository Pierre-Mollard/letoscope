//! Device trees: the texts of `compatible`, that say which driver a device needs.

use super::{Kind, Name, without_comments};

pub(crate) fn names(text: &str) -> Vec<Name> {
    const PROPERTY: &str = "compatible";
    let clean = without_comments(text, &["//"]);
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = clean[from..].find(PROPERTY) {
        let start = from + at;
        from = start + PROPERTY.len();
        let is_part = |one: char| one.is_ascii_alphanumeric() || matches!(one, '-' | '_' | ',');
        let is_inside = clean[..start].ends_with(is_part);
        let Some(value) = clean[from..]
            .trim_start()
            .strip_prefix('=')
            .filter(|_| !is_inside)
        else {
            continue;
        };
        let value_start = clean.len() - value.len();
        let end = value.find(';').unwrap_or(value.len());
        // `"a", "b"`: every other part is between quotes.
        let mut at = value_start;
        for (number, part) in value[..end].split('"').enumerate() {
            if number % 2 == 1 && !part.is_empty() {
                found.push(Name {
                    kind: Kind::Device,
                    text: part.into(),
                    word: at..at + part.len(),
                    is_definition: false,
                });
            }
            at += part.len() + 1;
        }
        from = value_start + end;
    }
    found
}

#[cfg(test)]
mod tests {
    use crate::Language;
    use crate::tests::shown;

    #[test]
    fn devices() {
        let text = "/ {\n\tcompatible = \"a,board\", \"a,chip\";\n\t/* compatible = \"no\"; */\n\tuart { compatible=\"b,uart-2\"; };\n\tis-compatible = \"no\";\n\tincompatible;\n};\n";
        assert_eq!(
            shown(Language::DeviceTree, text),
            "-a,board -a,chip -b,uart-2"
        );
    }
}
