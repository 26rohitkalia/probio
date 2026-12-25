MEMORY { rom (rx) : ORIGIN = 0x0, LENGTH = 256K ram (rwx) : ORIGIN = 0x800100, LENGTH = 2K }
SECTIONS {
  .text : { KEEP(*(.vectors)) *(.text*)  . = ALIGN(4); } > rom
  .data : { DATA_START = .; *(.rodata*) *(.data* .sdata*) . = ALIGN(4); DATA_END = .; } > ram AT > rom
  DATA_FROM = LOADADDR(.data);
  .bss (NOLOAD) : { BSS_START = .; __bss_start = .; *(.bss* .sbss* COMMON) . = ALIGN(4); BSS_END = .; __bss_end = .; } > ram
  /* Beyond what 16 bits reach, in words and in bytes. */
  .far 0x20100 : { KEEP(*(.far_data)) KEEP(*(.far)) } > rom
  /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) *(.init*) }
}
