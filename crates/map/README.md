# map

The map of a project, for `letoscope map`. It knows nothing about C: it gets the files and the links between them, as an `Outline` of
[`model`](../model/README.md).

- **The places** (`layout.rs`). Each folder is a ball, with its files and the balls of its folders inside. In a ball, everything pushes the
  rest away, and the links pull together what they join. Nothing is random: the same project always gives the same map.
- **The colors** (`colors.rs`): the one of the project, from its name, and the ones of its biggest folders.
- **The web server** (`serve.rs`), only on this computer, on a free port. Its address has a secret key, new each time: nothing is answered
  without it.
- **The page** is [`map-page`](../map-page/README.md). Once `trunk` has built it, its files are put inside the program.
