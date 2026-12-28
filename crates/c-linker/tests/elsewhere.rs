//! The names that go from C to the files in other languages, and back.

mod common;

use c_linker::{LinkKind, OtherFile, OtherKind, OtherName, Project, View};

use common::path;

/// `+f` defines a function, `-f` uses it, and `"a"` is the text of a device.
fn other(path: &str, names: &str) -> OtherFile {
    let names = names.split(' ').zip(0..).map(|(word, number)| {
        let (kind, name) = match word.strip_prefix('"') {
            Some(text) => (OtherKind::Text("compatible"), text.trim_end_matches('"')),
            None => (OtherKind::Symbol, &word[1..]),
        };
        OtherName {
            kind,
            name: name.into(),
            start: number * 10,
            length: name.len() as u32,
            is_definition: word.starts_with('+'),
        }
    });
    OtherFile {
        path: path.into(),
        names: names.collect(),
    }
}

fn read(files: &[(&str, &str)], others: Vec<OtherFile>) -> Project {
    let mut project = common::project(files);
    project.set_other_files(others);
    project
}

/// What a name used in `main.c` refers to: `Certain a.S`.
fn ask(project: &Project, name: &str) -> String {
    let view = View::new(project, project.find_file("main.c").unwrap());
    let mut uses = view.file().uses().iter();
    let used = uses.find(|used| project.name(used.name()) == name).unwrap();
    let links = view.links(used).unwrap();
    let own = links.list.iter().map(|link| path(project, link.place.file));
    let others = links
        .elsewhere
        .iter()
        .map(|&place| project.other_name(place).0);
    let files: Vec<&str> = own.chain(others).collect();
    format!("{:?} {}", links.kind, files.join(" "))
}

const MAIN: &str = "void copy(int *a);\nvoid f(void) { copy(0); }\n";

#[test]
fn functions_in_assembly() {
    let main = [("main.c", MAIN)];
    assert_eq!(ask(&read(&main, vec![]), "copy"), "Outside ");
    let one = || other("a.S", "+copy -f");
    let project = read(&main, vec![one()]);
    assert_eq!(ask(&project, "copy"), "Certain a.S");
    // Two of them are never in the same program.
    let project = read(&main, vec![one(), other("b.S", "+copy")]);
    assert_eq!(ask(&project, "copy"), "DependsOnBuild a.S b.S");
    let with_c = [("main.c", MAIN), ("copy.c", "void copy(int *a) { }\n")];
    assert_eq!(
        ask(&read(&with_c, vec![one()]), "copy"),
        "DependsOnBuild copy.c a.S"
    );
    // It is only for its own file.
    let is_static = [(
        "main.c",
        "static void copy(int *a) { }\nvoid f(void) { copy(0); }\n",
    )];
    assert_eq!(
        ask(&read(&is_static, vec![one()]), "copy"),
        "Certain main.c"
    );
    // A use is not a definition.
    assert_eq!(
        ask(&read(&main, vec![other("a.S", "-copy")]), "copy"),
        "Outside "
    );
}

#[test]
fn processors() {
    let files = [
        ("main.c", MAIN),
        ("arch/arm/copy.c", "void copy(int *a) { }\n"),
    ];
    let others = vec![
        other("arch/arm/a.S", "-copy"),
        other("arch/x86/a.S", "-copy +copy"),
    ];
    let project = read(&files, others);
    let from = |path: &str| {
        let used = project.elsewhere("copy").iter().copied();
        let mut used = used.filter(|&place| !project.other_name(place).1.is_definition);
        let place = used.find(|&place| project.other_name(place).0 == path);
        let (path, name) = project.other_name(place.unwrap());
        let links = project.links_from(path, name);
        let own = links
            .list
            .iter()
            .map(|link| common::path(&project, link.place.file));
        let others = links
            .elsewhere
            .iter()
            .map(|&place| project.other_name(place).0);
        own.chain(others).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(from("arch/arm/a.S"), "arch/arm/copy.c");
    assert_eq!(from("arch/x86/a.S"), "arch/x86/a.S");
}

#[test]
fn texts() {
    let code = "\
struct id { const char *compatible; const char *name; };
struct id ids[] = { { .compatible = \"a,b\", .name = \"c\" }, { .compatible = \"a\" \"b\" } };
DECLARE(one, \"a,b\", f);
#define X \"a,b\"
void f(void) { g(\"a,b\"); }
";
    let project = read(&[("main.c", code)], vec![other("a.dts", "\"a,b\"")]);
    let found = |text: &str| {
        let places = project.given_texts(text, "compatible");
        let places = places
            .iter()
            .map(|&(_, start)| &code[start as usize..][..text.len()]);
        places.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(found("a,b"), "a,b a,b");
    assert_eq!(found("c"), "");
    assert_eq!(project.elsewhere("a,b").len(), 1);
}

#[test]
fn changes() {
    let mut project = read(
        &[("main.c", MAIN)],
        vec![other("a.S", "+copy"), other("b.S", "-f")],
    );
    project.replace_other_file(other("a.S", "+move"), None);
    assert_eq!(ask(&project, "copy"), "Outside ");
    project.replace_other_file(other("a.S", "+move +copy"), None);
    assert_eq!(ask(&project, "copy"), "Certain a.S");
    project.replace_other_file(other("0.S", "+copy"), None);
    assert_eq!(ask(&project, "copy"), "DependsOnBuild 0.S a.S");
    let (path, name) = project.other_name(project.elsewhere("f")[0]);
    let links = project.links_from(path, name);
    assert_eq!(links.kind, LinkKind::Certain);
    assert_eq!(project.other_file("b.S").unwrap().names.len(), 1);
}
