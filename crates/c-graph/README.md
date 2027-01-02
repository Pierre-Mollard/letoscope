# c-graph

Turns the links of [`c-linker`](../c-linker/README.md) into the graph of [`model`](../model/README.md), that the map draws. It is the only
crate that knows both. It doesn't read the disk: it is given a project that is already linked.

- Each C file and header is a point, and so is each file in assembly, linker script or device tree that shares a name with the C code.
- A file that calls a function is linked with the file that defines it, and also with the header that only declares it.
- The links that are not sure are there too, each with its kind.
- A call through a pointer is linked with the functions that it can reach, and has the name of its field: `file_operations.read`. The types of
  the project must have been followed before, with `Project::set_pointers`. Otherwise, such a call goes to all that is stored in any field with
  this name, as "can't tell".
- An `#include` is never a use.

```rust
use c_linker::{FileContent, Project};
use c_parser::{Macros, Source};

let files = [("queue.c", "void push(int a) { }"), ("main.c", "void push(int a);\nint main(void) { push(1); }")];
let macros = Macros::default();
let contents = files.map(|(path, code)| FileContent::read(path, &Source::new(code.as_bytes()), &macros));
let project = Project::new(macros, contents.into());

let graph = c_graph::graph(&project, |_| None);
let link = &graph.links()[0];
assert_eq!((graph.path(link.from), graph.path(link.to)), ("main.c", "queue.c"));
```
