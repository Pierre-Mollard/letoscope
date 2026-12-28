# beyond-c

Finds the names that a kernel, a bootloader or a firmware shares between its C code and its other files. It has no dependency,
and it knows nothing about C, letoscope or the disk.

| Files | What defines a name | What uses it |
|---|---|---|
| Kconfig | `config SMP` | `depends on SMP`, `select SMP`, and `$(CONFIG_SMP)` in a Makefile |
| device trees (`.dts`, `.dtsi`, `.dtso`) | | `compatible = "vendor,chip-uart"` |
| assembly (`.S`, `.s`) | `SYM_FUNC_START(f)`, `ENTRY(f)`, `.globl f` with its label | `call f`, `bl f`, `EXPORT_SYMBOL(f)` |
| linker scripts (`.ld`, `.lds`, `.lds.S`, `.lds.h`) | `_end = .;`, `PROVIDE(_end = .)` | `KEEP`, `ASSERT`, or another expression |

Only the names are read, not the languages: an `#if` has all its sides, and an instruction means nothing.

```rust
use beyond_c::{Index, Kind};

let mut index = Index::default();
index.add("drivers/Kconfig", "config USB\n\tbool \"USB support\"\n\tdepends on PCI\n");
let found = index.definitions(Kind::Option, "USB");
assert_eq!(found[0].path, "drivers/Kconfig");
assert_eq!(index.about(found[0]).unwrap().title.as_deref(), Some("USB support"));
```
