//! The lists of Kbuild, in a project made like Linux.

mod common;

use build_files::{Condition, Configuration, Kbuild, OptionKind, ProductKind};
use common::Files;

fn build(files: Files) -> Kbuild {
    let script = [
        ("scripts/Makefile.build", ""),
        (
            "scripts/Kbuild.include",
            "build := -f $(srctree)/scripts/Makefile.build obj",
        ),
    ];
    let files: Vec<_> = files.iter().copied().chain(script).collect();
    let text = |path: &str| {
        let found = files.iter().find(|(other, _)| *other == path);
        found.map(|(_, text)| text.to_string())
    };
    let build = Kbuild::read(files.iter().map(|(path, _)| *path), &text);
    build.expect("it is made with Kbuild")
}

/// `usb/core.c when CONFIG_USB = y`, for each file.
fn read(files: Files) -> Vec<String> {
    let build = build(files);
    let files = build.files.iter();
    files
        .map(|one| format!("{} when {}", one.file, one.when))
        .collect()
}

#[test]
fn objects_and_folders() {
    let found = read(&[
        ("Makefile", ""),
        ("Kbuild", "obj-y += init/\nobj-$(CONFIG_USB) += usb/"),
        ("init/Makefile", "obj-y := main.o"),
        ("init/main.c", ""),
        // An object made of others, and one that has its own source.
        (
            "usb/Makefile",
            "obj-y += core.o\ncore-y := hub.o\ncore-$(CONFIG_PCI) += pci.o\nobj-$(CONFIG_LED) += led.o",
        ),
        ("usb/hub.c", ""),
        ("usb/pci.c", ""),
        ("usb/led.c", ""),
    ]);
    assert_eq!(found[0], "init/main.c when always");
    // With `CONFIG_USB = m`, only the modules of the folder are built, not its `obj-y`.
    assert_eq!(found[1], "usb/hub.c when CONFIG_USB = y");
    assert!(found[2].starts_with("usb/led.c when") && found[2].contains("CONFIG_LED = m"));
    // In the kernel itself, a part that is only a module is left out.
    assert!(found[3].contains("CONFIG_PCI = y") && !found[3].contains("CONFIG_PCI = m"));
}

/// All the architectures are read at once: each one gives its folders and its variables.
#[test]
fn architectures() {
    let found = read(&[
        (
            "Makefile",
            "include $(srctree)/arch/$(SRCARCH)/Makefile\nexport BITS SRCARCH",
        ),
        ("Kbuild", "obj-y += arch/$(SRCARCH)/ lib/"),
        ("arch/arm/Makefile", "BITS := 32"),
        ("arch/arm/Kbuild", "obj-y += a.o"),
        ("arch/arm/a.c", ""),
        ("arch/x86/Makefile", "BITS := 64"),
        ("arch/x86/Kbuild", "obj-y += x.o"),
        ("arch/x86/x.c", ""),
        ("lib/Makefile", "lib-y += copy_$(BITS).o"),
        ("lib/copy_32.c", ""),
        ("lib/copy_64.c", ""),
    ]);
    let expected = [
        "arch/arm/a.c when SRCARCH = arm",
        "arch/x86/x.c when SRCARCH = x86",
        "lib/copy_32.c when SRCARCH = arm",
        "lib/copy_64.c when SRCARCH = x86",
    ];
    assert_eq!(found, expected);
}

/// The files of each product: `usb/core.ko when CONFIG_USB = m: usb/hub.c`.
fn products(build: &Kbuild) -> Vec<String> {
    let products = build.products.iter().map(|one| {
        let files = one.files.iter().map(|(when, file)| match when {
            Condition::Always => file.to_string(),
            _ => format!("{file} ({when})"),
        });
        let files: Vec<_> = files.collect();
        format!("{} when {}: {}", one.path, one.when, files.join(", "))
    });
    products.collect()
}

#[test]
fn modules() {
    let mut build = build(&[
        ("Makefile", "KBUILD_CFLAGS := -DALL\nexport KBUILD_CFLAGS"),
        ("Kbuild", "obj-$(CONFIG_USB) += usb/"),
        (
            "usb/Makefile",
            "obj-$(CONFIG_HUB) += usb-core.o\nusb-core-y := hub.o\nusb-core-$(CONFIG_PCI) += pci.o\n\
             lib-y += tools.o",
        ),
        ("usb/hub.c", ""),
        ("usb/pci.c", ""),
        ("usb/tools.c", ""),
    ]);
    let found = products(&build);
    assert_eq!(found.len(), 3, "{found:?}");
    // The kernel only takes the folder when it isn't a module itself.
    let kernel = "vmlinux when always: usb/hub.c (CONFIG_USB = y and CONFIG_HUB = y), ";
    assert!(found[0].starts_with(kernel), "{}", found[0]);
    assert!(!found[0].contains("CONFIG_USB = m"));
    assert!(found[1].starts_with("usb/lib.a when CONFIG_USB = y or CONFIG_USB = m: usb/tools.c"));
    let module =
        "usb/usb-core.ko when (CONFIG_USB = y or CONFIG_USB = m) and CONFIG_HUB = m: usb/hub.c, ";
    assert!(found[2].starts_with(module), "{}", found[2]);
    // A part that is a module goes in the module.
    assert!(found[2].ends_with("usb/pci.c (CONFIG_PCI = y or CONFIG_PCI = m)"));
    assert_eq!(build.products[2].kind, ProductKind::Module);
    let hub = build.files[0].clone();
    let options = build.options(&hub);
    let value = |name: &str| {
        let mut macros = options.macros.iter().filter(|one| *one.name == *name);
        macros.next().map(|one| one.when.to_string())
    };
    assert_eq!(value("ALL").as_deref(), Some("always"));
    assert_eq!(value("MODULE").as_deref(), Some("CONFIG_HUB != y"));
}

/// The options come from the top, the folders above, the folder, then the file.
#[test]
fn options() {
    let mut build = build(&[
        (
            "Makefile",
            "LINUXINCLUDE := -I$(srctree)/include -include $(srctree)/include/kconfig.h\n\
             KBUILD_CPPFLAGS := -D__KERNEL__\nCC_FLAGS_FTRACE := -pg\n\
             CC_FLAGS_FTRACE += $(if $(CONFIG_FENTRY),-mfentry)\n\
             KBUILD_CFLAGS := -pg -DNAME='\"a b\"'\n\
             export LINUXINCLUDE KBUILD_CPPFLAGS KBUILD_CFLAGS CC_FLAGS_FTRACE",
        ),
        ("Kbuild", "obj-y += net/"),
        (
            "net/Makefile",
            "subdir-ccflags-y := -DNET\nccflags-y := -DONLY_NET\nobj-y += ip/",
        ),
        (
            "net/ip/Makefile",
            "KBUILD_CFLAGS := $(subst $(CC_FLAGS_FTRACE),,$(KBUILD_CFLAGS)) -DIP\n\
             ccflags-$(CONFIG_DEBUG) := -DDEBUG\nCFLAGS_a.o := -I$(src)/a -DA=1\nobj-y := a.o b.o",
        ),
        ("net/ip/a.c", ""),
        ("net/ip/b.c", ""),
        ("include/kconfig.h", ""),
    ]);
    let files = build.files.clone();
    let mut shown = |number: usize| {
        let options = build.options(&files[number]);
        let folders = options.folders.iter().map(|one| one.text.to_string());
        let macros = options.macros.iter().map(|one| {
            let value = one.value.as_deref().unwrap_or_default();
            format!("{}={value} {}", one.name, one.when)
        });
        let included = options.included.iter().map(|(_, path)| path.to_string());
        let all: Vec<_> = folders.chain(included).chain(macros).collect();
        all.join(", ")
    };
    let folders = |own: &str| format!("./include, {own}net/ip, ");
    let headers = "include/kconfig.h, include/linux/compiler_types.h, ";
    let common = "NAME=\"a b\" always, NET=1 always, __KERNEL__=1 always";
    let own = "DEBUG=1 CONFIG_DEBUG = y, IP=1 always, KBUILD_BASENAME=";
    let wanted = format!(
        "{}{headers}A=1 always, {own}\"a\" always, {common}",
        folders("net/ip/a, ")
    );
    assert_eq!(shown(0), wanted);
    let wanted = format!("{}{headers}{own}\"b\" always, {common}", folders(""));
    assert_eq!(shown(1), wanted);
}

/// What no list says, but that the rules need: the image, a renamed object, a copied source.
#[test]
fn rules() {
    let build = build(&[
        (
            "Makefile",
            "export srctree\ninclude $(srctree)/scripts/Kbuild.include\nall: bzImage\nboot := boot\n\
             bzImage: vmlinux\n\t$(Q)$(MAKE) $(build)=$(boot) $(boot)/$@\nvmlinux: ;",
        ),
        ("Kbuild", "obj-y += stub/"),
        (
            "boot/Makefile",
            "setup-y := main.o\nsetup-$(CONFIG_VGA) += vga.o\n\
             SETUP := $(addprefix $(obj)/,$(setup-y))\n\
             $(obj)/bzImage: $(obj)/setup.bin $(obj)/inside/vmlinux\n\
             $(obj)/setup.bin: $(SETUP)\n\
             $(obj)/inside/vmlinux: FORCE\n\t$(MAKE) $(build)=$(obj)/inside $@",
        ),
        ("boot/main.c", ""),
        ("boot/vga.c", ""),
        ("boot/unused.c", ""),
        (
            "boot/inside/Makefile",
            "$(obj)/vmlinux: $(addprefix $(obj)/,head.o)",
        ),
        ("boot/inside/head.c", ""),
        (
            "stub/Makefile",
            "obj-y := gop.stub.o lib-fdt.o x509.asn1.o gone.o\n\
             $(obj)/%.stub.o: $(obj)/%.o FORCE\n\t$(call if_changed,copy)\n\
             $(obj)/lib-%.o: $(srctree)/lib/%.c FORCE\n\t$(call if_changed_rule,cc_o_c)",
        ),
        ("stub/gop.c", ""),
        ("stub/x509.asn1", ""),
        ("lib/fdt.c", ""),
    ]);
    let files: Vec<_> = build.files.iter().map(|one| &*one.file).collect();
    let wanted = [
        "boot/inside/head.c",
        "boot/main.c",
        "boot/vga.c",
        "lib/fdt.c",
        "stub/gop.c",
    ];
    assert_eq!(files, wanted);
    let found = products(&build);
    let image = "boot/bzImage when always: boot/main.c, boot/vga.c (CONFIG_VGA = y)";
    assert!(found.iter().any(|one| one == image), "{found:?}");
    // What is missing is said, with the reason.
    let reasons: Vec<_> = build.not_read.iter().map(|one| &*one.reason).collect();
    let wanted = [
        "an object whose source is made during the build: x509.asn1.o",
        "an object without a source in the project: gone.o",
    ];
    assert_eq!(reasons, wanted);
}

/// The boards of U-Boot, and its first stages, which are made of the same files with other options.
#[test]
fn stages_and_boards() {
    let build = build(&[
        (
            "Makefile",
            "BOARD := $(CONFIG_SYS_BOARD:\"%\"=%)\nlibs-y += drivers/ board/$(BOARD)/\n\
             u-boot-dirs := $(patsubst %/,%,$(libs-y))",
        ),
        (
            "scripts/Makefile.xpl",
            "include $(srctree)/scripts/Kbuild.uboot\nlibs-y += drivers/\n\
             u-boot-spl-dirs := $(patsubst %/,$(obj)/%,$(libs-y))",
        ),
        (
            "scripts/Kbuild.uboot",
            "ifeq ($(CONFIG_SPL_BUILD),y)\nPHASE_ := SPL_\nelse\nPHASE_ :=\nendif",
        ),
        (
            "drivers/Makefile",
            "obj-$(CONFIG_$(PHASE_)DM) += dm.o\nifdef CONFIG_$(PHASE_)BLK\nobj-y += blk.o\nendif",
        ),
        ("drivers/dm.c", ""),
        ("drivers/blk.c", ""),
        ("board/pi/Makefile", "obj-y := pi.o"),
        ("board/pi/pi.c", ""),
        (
            "board/zynq/Makefile",
            "obj-y := $(shell echo $(CONFIG_TREE))/init.o",
        ),
        ("board/zynq/zc702/init.c", ""),
        ("board/zynq/zc706/init.c", ""),
    ]);
    let compiled = |options: &[(&'static str, &'static str)]| {
        let options = Options(options.to_vec());
        let files = build.files.iter();
        let files = files.filter(|one| one.when.holds(&options).unwrap_or(false));
        files.map(|one| &*one.file).collect::<Vec<_>>()
    };
    let last = compiled(&[
        ("CONFIG_SYS_BOARD", "pi"),
        ("CONFIG_DM", "y"),
        ("CONFIG_SPL_BLK", "y"),
    ]);
    assert_eq!(last, ["board/pi/pi.c", "drivers/dm.c"]);
    let first = compiled(&[
        ("CONFIG_SPL_BUILD", "y"),
        ("CONFIG_DM", "y"),
        ("CONFIG_SPL_BLK", "y"),
    ]);
    assert_eq!(first, ["drivers/blk.c"]);
    let board = compiled(&[("CONFIG_SYS_BOARD", "zynq"), ("CONFIG_TREE", "zc706")]);
    assert_eq!(board, ["board/zynq/zc706/init.c"]);
    let names: Vec<_> = build.products.iter().map(|one| &*one.path).collect();
    assert!(
        names.starts_with(&["u-boot", "spl/u-boot-spl"]),
        "{names:?}"
    );
}

struct Options(Vec<(&'static str, &'static str)>);
impl Configuration for Options {
    fn option(&self, name: &str) -> Option<String> {
        let found = self.0.iter().find(|(other, _)| *other == name);
        found.map(|(_, value)| value.to_string())
    }
    fn shell(&self, _: &str) -> String {
        String::new()
    }
    fn configure(&self, _: &str) -> String {
        String::new()
    }
}

const KCONFIG: &str = r#"
mainmenu "Test"
source "arch/$(SRCARCH)/Kconfig"

config MODULES
	bool "Modules"
	modules

menu "Buses"
	visible if EXPERT

config EXPERT
	bool "Expert"

config PCI
	bool "PCI"
	depends on HAS_PCI # not everywhere
	help
	  config FAKE is only a word of this text:
	    select NOTHING

config USB
	tristate "USB"
	depends on PCI && \
		!TINY
	select USB_COMMON
	imply LED if !EXPERT

config USB_COMMON
	tristate

endmenu

config LED
	tristate "Led"

config FAST
	def_bool !SLOW

choice
	prompt "Speed"
config SLOW
	bool "Slow"
config MEDIUM
	bool "Medium"
config SLOWER
	bool "Slower"
config QUICK
	bool "Quick"
endchoice

config TINY
	bool "Tiny"

config BOARD
	string
	default "one" if SLOW
	default "two" if MEDIUM
"#;

/// Two files that are never in the same build: their options can't both be on.
#[test]
fn impossible_together() {
    let names = [
        "USB",
        "USB_COMMON",
        "TINY",
        "SLOW",
        "MEDIUM",
        "FAST",
        "HAS_PCI",
        "X86_32",
        "GONE",
    ];
    let lines: Vec<_> = names
        .iter()
        .map(|name| format!("obj-$(CONFIG_{name}) += {name}.o"))
        .collect();
    let makefile = format!(
        "{}\nifeq ($(CONFIG_BOARD),\"two\")\nobj-y += two.o\nendif\n\
         obj-$(CONFIG_SLOW) += slows.o\nobj-$(CONFIG_SLOWER) += slows.o\n\
         obj-$(CONFIG_MEDIUM) += others.o\nobj-$(CONFIG_QUICK) += others.o",
        lines.join("\n")
    );
    let sources = names.map(|name| format!("{name}.c"));
    let mut files = vec![
        ("Makefile", "export srctree"),
        ("Kbuild", &*makefile),
        ("Kconfig", KCONFIG),
        ("arch/x86/Makefile", ""),
        ("arch/arm/Makefile", ""),
        (
            "arch/x86/Kconfig",
            "config X86_32\n\tbool \"32 bits\"\nconfig HAS_PCI\n\tdef_bool !X86_32",
        ),
        ("arch/arm/Kconfig", "config NOTHING\n\tbool"),
        ("two.c", ""),
        ("slows.c", ""),
        ("others.c", ""),
    ];
    files.extend(sources.iter().map(|name| (&**name, "")));
    let mut build = build(&files);
    let known = build.together();
    let together =
        |one: &str, other: &str| known.can_be(&format!("{one}.c"), &format!("{other}.c"));
    assert!(together("USB", "USB_COMMON") && together("USB", "SLOW"));
    // `depends on`, directly or not.
    assert!(!together("USB", "TINY"));
    assert!(!together("USB", "X86_32"), "HAS_PCI needs 64 bits");
    // One option of a choice, and what a default says of another.
    assert!(!together("SLOW", "MEDIUM"));
    // The same for two files that are each made for several options of it.
    assert!(!together("slows", "others") && together("slows", "SLOW"));
    assert!(!together("SLOW", "FAST") && together("MEDIUM", "FAST"));
    assert!(together("two", "MEDIUM") && !together("two", "SLOW"));
    // Nothing describes this one.
    assert!(!together("GONE", "GONE"));

    let usb = build.option("USB").expect("it is described");
    assert_eq!(usb.kind, OptionKind::Tristate);
    assert_eq!(usb.needs.to_string(), "CONFIG_TINY != y and CONFIG_PCI = y");
    let common = build.option("CONFIG_USB_COMMON").expect("it is described");
    assert_eq!(common.selected_by, ["CONFIG_USB".into()]);
    assert_eq!(
        build.option("SLOW").expect("it is described").instead_of,
        [
            "CONFIG_MEDIUM".into(),
            "CONFIG_SLOWER".into(),
            "CONFIG_QUICK".into()
        ]
    );
    assert!(
        build.option("FAKE").is_none(),
        "the text of `help` is not read"
    );

    // Real configurations are allowed, the others aren't.
    let good = [
        ("SRCARCH", "x86"),
        ("CONFIG_HAS_PCI", "y"),
        ("CONFIG_EXPERT", "y"),
        ("CONFIG_PCI", "y"),
        ("CONFIG_USB", "y"),
        ("CONFIG_USB_COMMON", "y"),
        ("CONFIG_MEDIUM", "y"),
        ("CONFIG_FAST", "y"),
        ("CONFIG_BOARD", "two"),
    ];
    assert_eq!(
        build.not_allowed(&Options(good.to_vec())),
        Vec::<String>::new()
    );
    let without = |name: &str| {
        let left = good.iter().copied().filter(|(other, _)| *other != name);
        Options(left.collect())
    };
    assert_eq!(
        build.not_allowed(&without("CONFIG_USB_COMMON")),
        ["CONFIG_USB_COMMON"]
    );
    assert_eq!(build.not_allowed(&without("CONFIG_FAST")), ["CONFIG_FAST"]);
    // Without what it depends on, it can't be there. What it turns on neither.
    let found = build.not_allowed(&without("CONFIG_PCI"));
    assert_eq!(found, ["CONFIG_USB", "CONFIG_USB_COMMON"]);
}

/// The folders of the headers, with a `?` when they are not always there: one list for each architecture.
fn searches(build: &mut Kbuild, file: &str) -> Vec<String> {
    let searches = build.searches();
    let mut files = searches.files.iter();
    let (_, ways) = files.find(|(path, _)| **path == *file).expect("compiled");
    let ways = ways.iter().map(|&way| {
        let folders = searches.all[way].folders.iter().map(|one| {
            let path = one.path.as_deref().unwrap_or("outside");
            format!("{path}{}", if one.is_always { "" } else { "?" })
        });
        let folders: Vec<_> = folders.collect();
        folders.join(" ")
    });
    ways.collect()
}

#[test]
fn folders_of_headers() {
    let mut build = build(&[
        (
            "Makefile",
            "LINUXINCLUDE := -Iarch/$(SRCARCH)/include -Iinclude\n\
             LINUXINCLUDE += $(if $(CONFIG_NET),-Inet/include)\nexport LINUXINCLUDE",
        ),
        ("Kbuild", "obj-y += lib/\nobj-$(CONFIG_GPIO) += gpio/"),
        (
            "Kconfig",
            "source \"arch/$(SRCARCH)/Kconfig\"\n\
             config NET\n\tbool \"n\"\nconfig GPIO\n\tbool \"g\"\n\tdepends on ARM && NET",
        ),
        ("arch/arm/Kconfig", "config ARM\n\tdef_bool y"),
        ("arch/x86/Kconfig", "config X86\n\tdef_bool y"),
        ("arch/arm/Makefile", ""),
        ("arch/x86/Makefile", ""),
        ("lib/Makefile", "obj-y += a.o b.o\nCFLAGS_b.o := -Ilib/own"),
        ("lib/a.c", ""),
        ("lib/b.c", ""),
        (
            "gpio/Makefile",
            "ccflags-y := -Igpio/include\nobj-y += pin.o",
        ),
        ("gpio/pin.c", ""),
    ]);
    // One list for each architecture. The one of the file itself, `lib`, is left out.
    let expected = [
        "arch/arm/include include net/include?",
        "arch/x86/include include net/include?",
    ];
    assert_eq!(searches(&mut build, "lib/a.c"), expected);
    let own = searches(&mut build, "lib/b.c");
    assert!(own.len() == 2 && own.iter().all(|way| way.ends_with("lib/own")));
    // Its option needs ARM and NET.
    let expected = ["arch/arm/include include net/include gpio/include"];
    assert_eq!(searches(&mut build, "gpio/pin.c"), expected);
}

#[test]
fn macros() {
    let mut build = build(&[
        (
            "Makefile",
            "KBUILD_CPPFLAGS := -D__KERNEL__ -DOLD\nKBUILD_CPPFLAGS += $(if $(CONFIG_SMP),-DSMP)\n\
             export KBUILD_CPPFLAGS",
        ),
        ("Kbuild", "obj-$(CONFIG_USB) += usb/"),
        (
            "usb/Makefile",
            "ccflags-y := -DUSB -UOLD\nobj-$(CONFIG_HUB) += hub.o\nCFLAGS_hub.o := -DHUB=1",
        ),
        ("usb/hub.c", ""),
    ]);
    let macros = build.macros();
    assert_eq!(macros.len(), 1);
    let (file, macros) = &macros[0];
    let has = |name: &str| {
        let found = macros.iter().find(|one| *one.name == *name);
        found.map(|one| one.is_always)
    };
    assert_eq!(&**file, "usb/hub.c");
    let always = ["__KERNEL__", "USB", "HUB", "KBUILD_BASENAME"];
    assert!(always.iter().all(|name| has(name) == Some(true)));
    assert_eq!((has("SMP"), has("MODULE")), (Some(false), Some(false)));
    assert_eq!(has("OLD"), None);
}

/// BusyBox writes its `Kbuild` files from the comments of the C files, before the build.
#[test]
fn generated_lists() {
    let files = [
        ("scripts/gen_build_files.sh", ""),
        (
            "Makefile",
            "libs-y := coreutils/\nbusybox-dirs := $(patsubst %/,%,$(libs-y))\nall: ;\n",
        ),
        ("Config.in", "source coreutils/Config.in\n"),
        (
            "coreutils/Config.src",
            "menu \"Coreutils\"\nINSERT\nendmenu\n",
        ),
        (
            "coreutils/Kbuild.src",
            "lib-y :=\nINSERT\nlib-$(CONFIG_LESS) += cat.o\n",
        ),
        (
            "coreutils/cat.c",
            "//config:config CAT\n//config:\tbool \"cat\"\n//kbuild:lib-$(CONFIG_CAT) += cat.o\n",
        ),
        ("coreutils/ls.c", "//kbuild:lib-$(CONFIG_LS) += ls.o\n"),
    ];
    // Nothing describes the two others: they could be `m`.
    let expected = [
        "coreutils/cat.c when CONFIG_CAT = y or CONFIG_LESS = y or CONFIG_LESS = m",
        "coreutils/ls.c when CONFIG_LS = y or CONFIG_LS = m",
    ];
    assert_eq!(read(&files), expected);
    let option = build(&files).option("CONFIG_CAT");
    assert_eq!(option.map(|option| option.kind), Some(OptionKind::Bool));
}

/// The programs that the build runs, and those for the computer of the kernel, have nothing of the kernel.
#[test]
fn programs_of_the_build() {
    let files = [
        (
            "Makefile",
            "KBUILD_CFLAGS := -D__KERNEL__ -Iinclude\nKBUILD_HOSTCFLAGS := -DHOST\nexport KBUILD_CFLAGS KBUILD_HOSTCFLAGS\n",
        ),
        ("Kbuild", "obj-y += lib/ samples/"),
        (
            "lib/Makefile",
            "obj-y += main.o shared.o\nhostprogs := gen table\ntable-objs := table.o shared.o\n\
             HOSTCFLAGS_table.o := -Ilib/own\nccflags-y := -DLIB\n",
        ),
        ("lib/main.c", ""),
        ("lib/shared.c", ""),
        ("lib/gen.c", ""),
        ("lib/table.c", ""),
        (
            "samples/Makefile",
            "userprogs-always-$(CONFIG_SAMPLES) += show\nuserccflags += -DUSER\n",
        ),
        ("samples/show.c", ""),
        ("scripts/kconfig/Makefile", "hostprogs := conf\n"),
        ("scripts/kconfig/conf.c", ""),
        ("arch/x86/Makefile", ""),
    ];
    let mut build = build(&files);
    let macros = build.macros();
    let names = |file: &str| -> Vec<String> {
        let found = macros.iter().find(|(path, _)| **path == *file);
        let (_, macros) = found.expect("it is compiled");
        macros.iter().map(|one| one.name.to_string()).collect()
    };
    assert_eq!(
        names("lib/main.c"),
        ["__KERNEL__", "LIB", "KBUILD_BASENAME"]
    );
    assert_eq!(names("lib/gen.c"), ["HOST"]);
    assert_eq!(names("lib/table.c"), ["HOST"]);
    assert_eq!(names("samples/show.c"), ["USER"]);
    assert_eq!(names("scripts/kconfig/conf.c"), ["HOST"]);
    assert_eq!(searches(&mut build, "lib/table.c"), ["lib/own"]);
    assert!(!searches(&mut build, "lib/main.c").contains(&"lib/own".to_owned()));
    let expected = [
        "lib/gen when always: lib/gen.c",
        "lib/table when always: lib/shared.c, lib/table.c",
    ];
    let products = products(&build);
    for one in expected {
        assert!(
            products.iter().any(|product| product == one),
            "{products:?}"
        );
    }
    // This one is in the kernel, and in a program.
    let shared = build
        .files
        .iter()
        .filter(|one| &*one.file == "lib/shared.c");
    assert_eq!(shared.count(), 2);
    let show = build
        .files
        .iter()
        .find(|one| &*one.file == "samples/show.c");
    assert_eq!(show.unwrap().when.to_string(), "CONFIG_SAMPLES = y");
}
