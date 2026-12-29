# hardware-files

Reads the names that the files about the hardware share with the C code: assembly is about the processor, linker scripts about the
memory, and device trees about the devices. It has no dependency, and it knows nothing about C, letoscope or the disk. Linking the
names is the work of `c-linker`, that gets them as plain data.

| Files | What defines a name | What uses it |
|---|---|---|
| device trees (`.dts`, `.dtsi`, `.dtso`) | | `compatible = "vendor,chip-uart"` |
| assembly (`.S`, `.s`) | `SYM_FUNC_START(f)`, `ENTRY(f)`, `.globl f` with its label | `call f`, `bl f`, `EXPORT_SYMBOL(f)` |
| linker scripts (`.ld`, `.lds`, `.lds.S`, `.lds.h`) | `_end = .;`, `PROVIDE(_end = .)` | `KEEP`, `ASSERT`, or another expression |

Only the names are read, not the languages: an `#if` has all its sides, and an instruction means nothing. A language that is really
read one day gets its own crate. Nothing else goes here: Kconfig and the Makefiles are in `build-files`, and a programming language needs
its own parser, as C has `c-parser`.

```rust
use hardware_files::Language;

let language = Language::of("lib/copy.S").unwrap();
let names = language.names("SYM_FUNC_START(copy)\n\tcall check\n");
assert_eq!((&*names[0].text, names[0].is_definition), ("copy", true));
assert_eq!((&*names[1].text, names[1].is_definition), ("check", false));
```
