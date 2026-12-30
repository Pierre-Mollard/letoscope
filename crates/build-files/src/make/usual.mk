# What GNU Make knows by itself, for C.
# The user can choose those with a `?=`.
AR ?= ar
AS ?= as
CC ?= cc
CXX ?= g++
LD ?= ld
MAKE = make
SHELL = /bin/sh
MAKE_VERSION = 4.4
.FEATURES := archives cut-short-circuit else-if grouped-target jobserver order-only output-sync second-expansion shortest-stem target-specific undefine
ARFLAGS = rv
RM = rm -f
CPP = $(CC) -E
OUTPUT_OPTION = -o $@
COMPILE.c = $(CC) $(CFLAGS) $(CPPFLAGS) $(TARGET_ARCH) -c
COMPILE.cc = $(CXX) $(CXXFLAGS) $(CPPFLAGS) $(TARGET_ARCH) -c
COMPILE.S = $(CC) $(ASFLAGS) $(CPPFLAGS) $(TARGET_MACH) -c
LINK.c = $(CC) $(CFLAGS) $(CPPFLAGS) $(LDFLAGS) $(TARGET_ARCH)
LINK.cc = $(CXX) $(CXXFLAGS) $(CPPFLAGS) $(LDFLAGS) $(TARGET_ARCH)
LINK.o = $(CC) $(LDFLAGS) $(TARGET_ARCH)

%.o: %.c
	$(COMPILE.c) $(OUTPUT_OPTION) $<
%.o: %.cc
	$(COMPILE.cc) $(OUTPUT_OPTION) $<
%.o: %.cpp
	$(COMPILE.cc) $(OUTPUT_OPTION) $<
%.o: %.S
	$(COMPILE.S) $(OUTPUT_OPTION) $<
%: %.c
	$(LINK.c) $^ $(LOADLIBES) $(LDLIBS) -o $@
%: %.cc
	$(LINK.cc) $^ $(LOADLIBES) $(LDLIBS) -o $@
%: %.cpp
	$(LINK.cc) $^ $(LOADLIBES) $(LDLIBS) -o $@
