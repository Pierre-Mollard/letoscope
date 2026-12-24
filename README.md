# letoscope

**See, navigate and understand huge codebases, as a graph in your browser.**

> [!WARNING]
> **This project is fully vibe coded.** All the code is written by an AI (Claude). A human
> writes the spec and tests the results, but does not review the code. Keep that in mind
> before you rely on it, above all for professional use.

> [!NOTE]
> letoscope is being specified. There is nothing to run yet.

## The idea

letoscope will map a codebase to a graph of what depends on what, shown in a web page, and
open the code in your editor when you click on it. C comes first, with other languages later,
and Neovim is the first editor targeted.

## How it is made

- **Pierre Mollard** writes the spec, tests the results and makes the commits.
- **[Claude Code](https://claude.com/claude-code)** writes all the implementation.

If letoscope becomes popular, with a lot of professional use, the plan is to rework its
architecture and to review the new code. That remains to be seen: for now it is full vibe
code, hence the warning.

<p>
  <img src="docs/images/claude-code-vibe.svg" alt="A little orange pixel critter with sunglasses and headphones, vibing to music" width="144">
</p>

<sub>Claude, vibe coding: shades on, music up, nobody reading the diff.</sub>

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in letoscope by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
