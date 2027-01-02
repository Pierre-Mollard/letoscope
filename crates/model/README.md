# model

The graph that letoscope draws. It knows nothing about C, the disk or the web: each language brings a crate that fills it, such as
[`c-graph`](../c-graph/README.md).

- A point is a file, with the condition that says when it is built.
- A link goes from a file to another one that it really uses. Several uses between two files are one link, with the list of these uses.
- The includes are apart: including a file is not using it.

Each use has its own kind (certain, depends on the build, possible, can't tell) and its own condition. The kind of a link is the surest one
of its uses. A condition is a text, as the language writes it: only the crate of the language can say more about it.

```rust
use model::{FileLinks, Graph, NewUse, Point, Sureness, Target};

let files = ["main.c", "queue.c"].map(|path| Point { path: path.into(), when: None });
let mut main = FileLinks::default();
main.add_use(NewUse {
    to: 1,
    name: "push",
    start: 12,
    sureness: Sureness::Certain,
    target: Target::Definition,
    when: Some("defined(A)"),
});
let graph = Graph::new(files.into(), vec![main, FileLinks::default()]);

let link = &graph.links()[0];
assert_eq!(graph.path(link.to), "queue.c");
let uses = graph.uses(link);
assert_eq!(graph.name(&uses[0]), "push");
assert_eq!(graph.conditions(link), ["defined(A)"]);
```
