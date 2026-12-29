//! From a `.c` file to its header, and back.

mod common;

use c_queries::partners;

use common::{World, read};

fn of(world: &World, path: &str) -> Vec<String> {
    world.ask(|code| partners(code, path))
}

#[test]
fn there_and_back() {
    let world = World::new(&read(
        "
// file: src/queue.c
#include \"queue.h\"
#include \"all.h\"
void push(int a) { }
void pull(void) { }
static void hidden(void) { }
int count;
// file: include/queue.h
void push(int a);
extern int count;
// file: include/all.h
void push(int a);
void pull(void);
void run(void);
void stop(void);
extern int count;
// file: src/start.c
#include \"all.h\"
void run(void) { }
void stop(void) { }
// file: src/alone.c
#include \"all.h\"
static void push(int a) { }
int main(void) { return 0; }
",
    ));
    // The same name is better than more names.
    assert_eq!(of(&world, "src/queue.c"), ["include/queue.h"]);
    assert_eq!(of(&world, "include/queue.h"), ["src/queue.c"]);
    // No file has its name.
    assert_eq!(of(&world, "src/start.c"), ["include/all.h"]);
    assert_eq!(of(&world, "include/all.h"), ["src/queue.c", "src/start.c"]);
    // What is `static` is another thing, and no header announces `main`.
    assert!(of(&world, "src/alone.c").is_empty());
    assert!(of(&world, "src/nothing.c").is_empty());
}

#[test]
fn one_for_each_processor() {
    let world = World::new(&read(
        "
// file: clock.h
void start(void);
void stop(void);
void wait(void);
// file: arm/clock.c
#include \"../clock.h\"
void start(void) { }
void stop(void) { }
void wait(void) { }
// file: x86/clock.c
#include \"../clock.h\"
void start(void) { }
void stop(void) { }
// file: riscv/clock.c
#include \"../clock.h\"
void wait(void) { }
// file: riscv/timer.c
#include \"../clock.h\"
void start(void) { }
void stop(void) { }
",
    ));
    // Those that define less than half of the first one are left out.
    assert_eq!(of(&world, "clock.h"), ["arm/clock.c", "x86/clock.c"]);
    for path in [
        "arm/clock.c",
        "x86/clock.c",
        "riscv/clock.c",
        "riscv/timer.c",
    ] {
        assert_eq!(of(&world, path), ["clock.h"], "{path}");
    }
}

/// Files that share no name.
#[test]
fn same_name_only() {
    let world = World::new(&read(
        "
// file: src/shape.c
#include \"shape.h\"
#include \"api.h\"
void draw(void) { }
// file: include/shape.h
struct shape { int size; };
// file: include/api.h
void draw(void);
// file: include/task.h
void task_run(void);
// file: src/tasks.c
#include \"task.h\"
void task_run(void) { }
// file: stubs/task.c
#include \"task.h\"
// file: src/new.c
// file: src/new.h
// file: other/new.h
// file: src/config.c
// file: src/config.h.in
#undef HAS_A
// file: src/a.b.c
// file: src/a.h
/* Nothing. */
",
    ));
    // Its own header, with only types, and not the one that announces everything.
    assert_eq!(of(&world, "src/shape.c"), ["include/shape.h"]);
    assert_eq!(of(&world, "include/shape.h"), ["src/shape.c"]);
    // In the other direction, what it announces is better than a name.
    assert_eq!(of(&world, "include/task.h"), ["src/tasks.c"]);
    assert_eq!(of(&world, "stubs/task.c"), ["include/task.h"]);
    // Two files that were just created: only in the same folder.
    assert_eq!(of(&world, "src/new.c"), ["src/new.h"]);
    assert_eq!(of(&world, "src/new.h"), ["src/new.c"]);
    assert!(of(&world, "other/new.h").is_empty());
    // A template is a header.
    assert_eq!(of(&world, "src/config.c"), ["src/config.h.in"]);
    assert_eq!(of(&world, "src/config.h.in"), ["src/config.c"]);
    assert!(of(&world, "src/a.b.c").is_empty());
}

/// The same name far away is a coincidence.
#[test]
fn same_name_elsewhere() {
    let world = World::new(&read(
        "
// file: drivers/rtc/sysfs.c
#include <linux/sysfs.h>
#include \"rtc.h\"
void rtc_show(void) { }
// file: drivers/rtc/rtc.h
void rtc_show(void);
// file: include/linux/sysfs.h
struct file;
// file: arch/arm/mm/fault.h
void fault(void);
// file: arch/x86/mm/fault.c
void fault(void) { }
// file: parts/uart/src/uart.c
#include \"driver/uart.h\"
#include \"private.h\"
void uart_start(void) { }
// file: parts/uart/src/private.h
void uart_start(void);
// file: parts/uart/include/driver/uart.h
typedef int uart_t;
",
    ));
    assert_eq!(of(&world, "drivers/rtc/sysfs.c"), ["drivers/rtc/rtc.h"]);
    assert!(of(&world, "include/linux/sysfs.h").is_empty());
    // Nothing includes the header of another processor.
    assert!(of(&world, "arch/x86/mm/fault.c").is_empty());
    assert!(of(&world, "arch/arm/mm/fault.h").is_empty());
    let (code, header) = ("parts/uart/src/uart.c", "parts/uart/include/driver/uart.h");
    assert_eq!(of(&world, code), [header]);
    assert_eq!(of(&world, header), [code]);
}
