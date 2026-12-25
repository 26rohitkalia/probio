MEMORY { rom (rx) : ORIGIN = 0x08000000, LENGTH = 64K ram (rwx) : ORIGIN = 0x20000000, LENGTH = 8K }
SECTIONS {
  .text : { KEEP(*(.vectors)) *(.text*) *(.rodata* .srodata*) . = ALIGN(4); } > rom
  .data : { DATA_START = .;  *(.data* .sdata*) . = ALIGN(4); DATA_END = .; } > ram AT > rom
  DATA_FROM = LOADADDR(.data);
  .bss (NOLOAD) : { BSS_START = .; *(.bss* .sbss* COMMON) . = ALIGN(4); BSS_END = .; } > ram
  STACK_TOP = 0x20000000 + 8K;
  /DISCARD/ : { *(.ARM.*) *(.eh_frame*) *(.comment) *(.note*) *(.riscv.attributes) }
}
