//! The files that BusyBox writes before its build: `Kbuild` is `Kbuild.src`, with the lines `//kbuild:` of the C files
//! of its folder. `Config.in` comes from `Config.src` and `//config:` in the same way.

/// The script that writes them.
const SCRIPT: &str = "scripts/gen_build_files.sh";

/// The name that is written, its template, and how the lines of the C files start.
const KINDS: [(&str, &str, &str); 2] = [
    ("Kbuild", "Kbuild.src", "//kbuild:"),
    ("Config.in", "Config.src", "//config:"),
];

/// The paths of these files, and their texts. `top` is the folder of the project, with a `/` at the end.
pub(crate) fn files(
    paths: &[&str],
    top: &str,
    read: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let script = format!("{top}{SCRIPT}");
    if !paths.contains(&script.as_str()) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for path in paths.iter().filter(|path| path.starts_with(top)) {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let Some((written, _, start)) = KINDS.iter().find(|(_, template, _)| *template == name)
        else {
            continue;
        };
        let start_of_folder = match folder {
            "" => String::new(),
            _ => format!("{folder}/"),
        };
        let written = format!("{start_of_folder}{written}");
        // A build left one: it can be old.
        let mut sources: Vec<&str> = paths
            .iter()
            .copied()
            .filter(|path| is_source(path, &start_of_folder))
            .collect();
        sources.sort_unstable();
        let mut lines = String::new();
        for text in sources.into_iter().filter_map(read) {
            for line in text.lines().filter_map(|line| line.strip_prefix(start)) {
                lines += line;
                lines.push('\n');
            }
        }
        let template = read(path).unwrap_or_default();
        let mut text = String::new();
        for line in template.lines() {
            match line {
                "INSERT" => text += &lines,
                _ => {
                    text += line;
                    text.push('\n');
                }
            }
        }
        found.push((written, text));
    }
    found
}

fn is_source(path: &str, folder: &str) -> bool {
    let inside = path.strip_prefix(folder);
    inside.is_some_and(|name| name.ends_with(".c") && !name.contains('/'))
}
