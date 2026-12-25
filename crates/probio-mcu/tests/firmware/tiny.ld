MEMORY { rom (rx) : ORIGIN = 0x0, LENGTH = 8K ram (rwx) : ORIGIN = 0x800060, LENGTH = 512 }
SECTIONS {
  .text : { KEEP(*(.vectors)) *(.text*)  . = ALIGN(4); } > rom
  .data : { DATA_START = .; *(.rodata*) *(.data* .sdata*) . = ALIGN(4); DATA_END = .; } > ram AT > rom
  DATA_FROM = LOADADDR(.data);
  .bss (NOLOAD) : { BSS_START = .; *(.bss* .sbss* COMMON) . = ALIGN(4); BSS_END = .; } > ram
  STACK_TOP = 0x800060 + 512;
  /DISCARD/ : { *(.ARM.*) *(.eh_frame*) *(.comment) *(.note*) *(.riscv.attributes) }
}
