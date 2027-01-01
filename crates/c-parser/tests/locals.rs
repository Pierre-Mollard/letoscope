//! The local names. In the code, `[[a]]` is where a name is declared, and `«a»` where it is used.

use c_parser::{Locals, Macros, Source};

const MARKS: [&str; 4] = ["[[", "]]", "«", "»"];

/// The code without its marks, the offsets of the declarations, and those of the uses.
fn read(marked: &str) -> (String, Vec<usize>, Vec<usize>) {
    let (mut code, mut declared, mut used) = (String::new(), Vec::new(), Vec::new());
    let mut rest = marked;
    while let Some(one) = rest.chars().next() {
        let mark = MARKS.into_iter().find(|mark| rest.starts_with(mark));
        match mark {
            Some("[[") => declared.push(code.len()),
            Some("«") => used.push(code.len()),
            Some(_) => {}
            None => code.push(one),
        }
        rest = &rest[mark.map_or(one.len_utf8(), str::len)..];
    }
    (code, declared, used)
}

fn locals(code: &str) -> Locals {
    let mut macros = Macros::default();
    let source = Source::new(code.as_bytes());
    macros.add("a.h", &source);
    Locals::read(&source, "a.c", &Macros::default())
}

/// Every use leads to all the declarations, a declaration to itself, and all of them to all the places.
fn check(marked: &str) {
    let (code, declared, used) = read(marked);
    let locals = locals(&code);
    let mut all = [&declared[..], &used].concat();
    all.sort();
    for &start in &all {
        let around = &code[start..code.len().min(start + 20)];
        let found = locals.at(start);
        let found = found.unwrap_or_else(|| panic!("nothing at {start}: {around}\n{code}"));
        let is_right = if used.contains(&start) {
            found.declared == declared
        } else {
            found.declared.contains(&start)
        };
        assert!(
            is_right,
            "{:?} from {start}: {around}\n{code}",
            found.declared
        );
        let same = locals.same_as(found).into_iter();
        let same: Vec<_> = same.map(|one| one.name.start()).collect();
        assert_eq!(same, all, "from {start}: {around}\n{code}");
    }
}

/// Nothing local has this name at the places that are marked.
fn check_nothing(marked: &str) {
    let (code, declared, used) = read(marked);
    let locals = locals(&code);
    for start in declared.into_iter().chain(used) {
        assert_eq!(locals.at(start), None, "at {start}: {code}");
    }
}

#[test]
fn global_names_that_a_function_declares() {
    let code = "#define KEEP extern\nint z;\nvoid f(int a) { extern int b, c[2]; int d, g(int e); KEEP int h; b = d; }\n\
                void i(void) { extern void (*j)(void); k(); }";
    let global = locals(code).global.into_iter();
    let global = global.map(|name| &code[name.start()..name.end()]);
    assert_eq!(global.collect::<String>(), "bcghj");
}

#[test]
fn variables_and_parameters() {
    check("int f(int [[a]], char *b) { return «a» + b[«a»]; }");
    check("int f(void) { int b, *[[a]] = &b; *«a» = 1; return b + *«a»; }");
    check("void f(void) { foo_t *([[a]][3]); g(«a»[1]); }");
    check("void f(void) { foo_t [[a]] = { .a = 1 }; g(&«a», «a».a, x->a); }");
    check("void f(int (*[[a]])(int)) { «a»(1); (*«a»)(2); }");
    check("void f(void) { static const char [[a]][] = \"a\"; g(sizeof(«a») / sizeof «a»[0]); }");
    check("void f(void) { for (int [[i]] = 0; «i» < 3; «i»++) g(«i»); }");
    check("void f(int [[n]], int a[«n»]) { }");
    // Only announced: nothing uses it.
    check("int f(int [[a]]);");
    // Another function has its own one.
    check("int f(int a) { return a; } int g(int [[a]]) { return «a»; }");
}

#[test]
fn name_hidden_by_another_one() {
    check("int f(int [[a]]) { if («a») { int a = 2; g(a); } return «a»; }");
    check("int f(int a) { if (a) { int [[a]] = 2; g(«a»); } return a; }");
    check("void f(void) { int [[i]]; for (int i = 0; i < 3; i++) g(i); g(«i»); }");
    // Not the global one.
    check("int a; int f(int [[a]]) { return «a»; } int g(void) { return a; }");
    check_nothing("int [[a]]; int g(void) { return «a»; }");
}

#[test]
fn old_functions() {
    // The first one has no type.
    check("int f(«a», b) int [[a]]; char *b; { return «a» + *b; }");
    check("int f([[a]]) { return «a»; }");
}

#[test]
fn both_sides_of_a_condition() {
    check(
        "
int f(void) {
#ifdef A
    int [[n]] = 1;
#else
    long [[n]] = 2;
#endif
    return «n»;
}
",
    );
    check("int f(\n#ifdef A\nint [[a]]\n#else\nlong [[a]]\n#endif\n) { return «a»; }");
    // Declared on one side only.
    check("int f(void) {\n#ifdef A\nint [[n]] = 1;\n#endif\nreturn «n»; }");
    // Inside a side, there is only one.
    let (code, declared, used) = read(
        "
int f(void) {
#ifdef A
    int [[n]] = 1;
    g(«n»);
#else
    long [[n]] = 2;
#endif
    return «n»;
}
",
    );
    let locals = locals(&code);
    let at = |start: usize| locals.at(start).unwrap();
    assert_eq!(at(used[0]).declared, declared[..1]);
    assert_eq!(at(used[1]).declared, declared);
    for start in declared.iter().chain(&used) {
        assert_eq!(locals.same_as(at(*start)).len(), 4);
    }
}

#[test]
fn types_and_functions_inside_a_function() {
    check("void f(void) { typedef int [[foo]]; «foo» a; g((«foo»)a, sizeof(«foo»)); }");
    check("void f(void) { struct [[a]] { int a; }; struct «a» b; int a; g(&b, a); }");
    check("void f(void) { enum { [[RED]], BLUE }; g(«RED», BLUE); }");
    check("void f(void) { int [[g]](int a) { return a; } «g»(1); }");
    // The names of the fields are not local.
    check_nothing("void f(void) { struct a { int [[b]]; } c; c.«b» = 1; }");
    // They name something of another file.
    check_nothing("void f(void) { extern int [[a]]; int [[g]](void); «a» = «g»(); }");
}

/// The next version of C.
#[test]
fn declared_in_a_condition() {
    check("void f(int b) { if (int [[a]] = g(b); «a» > 1) h(«a»); else { h(«a»); } }");
    check("void f(int b) { if (foo_t *[[a]] = g(b)) h(«a»); else if (b) h(«a»); }");
    check("void f(int b) { switch (struct s *[[a]] = g(); «a»->b) { case 1: h(«a»); } }");
    // It goes away with the statement.
    check_nothing("void f(int b) { if (int a = g(b); a) h(a); else h(a); h(«a»); }");
    check_nothing("void f(int b) { for (;;) if (int a = g(b)) h(a); h(«a»); }");
    // The usual ones declare nothing.
    check_nothing("void f(int b) { if ((«a» = b) == 1) b = 2; if («a» * b) b = 3; }");
    check("void f(int [[b]]) { if ((«b» = ({ int a = 1; a; }))) h(«b»); }");
}

#[test]
fn labels_of_loops() {
    check(
        "void f(int b) { [[outer]]: for (;;) { while (b) { break «outer»; continue «outer»; } } }",
    );
    // A macro without its semicolon.
    check_nothing("void f(int b) { for (;;) { if (b) break; else continue; «END» } }");
}

#[test]
fn labels() {
    check("void f(void) { goto «out»; g(); goto «out»; [[out]]: h(); }");
    check("void f(void) { void *a = &&«on»; int out; [[on]]: goto *a; }");
    check("void f(void) { __label__ «a»; goto «a»; [[a]]: ; }");
    // Each function has its own ones, and a variable can have the same name.
    check("void f(void) { goto out; out: ; } void g(int out) { goto «out»; [[out]]: h(out); }");
    check("void f(void) { asm goto (\"\" : : : : «out»); [[out]]: ; }");
    check_nothing("void f(int a) { switch (a) { case «A»: break; default: ; } b ? «c» : «d»; }");
}

#[test]
fn macros() {
    let each = "#define each(p, h) for (p = (h)->next; p != (h); p = p->next)\n";
    check(&format!(
        "{each}void f(list *[[a]]) {{ list *p; each(p, «a») g(p); }}"
    ));
    check(&format!(
        "{each}void f(list *a) {{ list *[[p]]; each(«p», a) g(«p»); }}"
    ));
    // The macro declares its argument.
    check("#define WAIT(name) struct wait name = { 0 }\nvoid f(void) { WAIT([[a]]); g(&«a»); }");
    check("#define WAIT(name) struct wait w_##name\nvoid f(void) { WAIT([[a]]); g(&«w_a»); }");
    // It declares something that nobody told it: only its own call can be shown.
    let (code, declared, used) =
        read("#define VARS int err, n\nvoid f(void) { [[VARS]]; «err» = 1; }");
    let locals = locals(&code);
    assert_eq!(locals.at(used[0]).unwrap().declared, declared);
    assert_eq!(locals.at(declared[0]), None);
}

#[test]
fn macro_that_forgets_its_arguments() {
    check("#define debug(...)\nvoid f(int [[a]]) { debug(\"%d\", «a»); }");
    // The name of a field, that looks like the variable.
    let of = "#define of(p, type, member) ((type *)((char *)(p) - offsetof(type, member)))\n";
    let code = "void f(int *[[work]]) { g(of(«work», struct foo, work)); }";
    check(&format!("{of}{code}"));
    let code = "void f(int *work) { g(of(work, struct foo, «work»)); }";
    check_nothing(&format!("{of}{code}"));
    // Given to another macro.
    let new = "#define new(p, field, a) set((p), field, (a))\n#define set(p, field, a) (p)->field = (a)\n";
    check(&format!(
        "{new}void f(char *[[path]]) {{ new(p, path, «path»); }}"
    ));
    check_nothing(&format!(
        "{new}void f(char *path) {{ new(p, «path», path); }}"
    ));
}

#[test]
fn several_definitions_of_a_macro() {
    let code = "
#ifdef DEBUG
#define check(x) do { if (!(x)) fail(#x); } while (0)
#else
#define check(x) ((void)0)
#endif
void f(int [[a]]) { check(«a» > 0); }
";
    check(code);
    let code = "
#ifdef A
#define DECLARE(n) int n
#else
#define DECLARE(n) long n
#endif
void f(void) { DECLARE([[a]]); g(«a»); }
";
    check(code);
}

#[test]
fn parameters_of_macros() {
    check("#define MAX([[a]], b) ((«a») > (b) ? («a») : (b))\nint a;");
    check("#define NAME([[a]]) x_##«a» = #«a»");
    check("#define PRINT([[args]]...) printf(«args»)");
    check_nothing("#define «A» 1\n#define TWICE (2 * «A»)");
}

#[test]
fn code_that_is_not_finished() {
    check("void f(int [[a]]) { g(«a»; if («a» { \n}\nint b;");
    check("void f(int [[a]]) { int b = «a» +\n}");
    for code in ["", "}", "void f(", "goto a", "#define A(", "a:", "int f(a"] {
        locals(code);
    }
}

/// Nothing says what `OF` is: it hides the parameters from old compilers.
#[test]
fn parameters_in_a_macro() {
    check("int f OF((a_t *b, int [[a]]))\n{\n    return «a»;\n}");
    check("int EXPORT f OF((a_t [[a]], int b))\n{\n    return «a»;\n}");
    check("void g OF((FILE *a, int b));\nint f OF((int [[a]])) { return «a»; }");
}

#[test]
fn constant_pointers_to_functions() {
    check("void f(void) { b_t (*const [[a]])(c_t *d) = g; «a»(1); }");
    check("void f(void) { b_t *(*const [[a]])(c_t d) = g; «a»(1); }");
}
