#!/bin/bash
# Builds each program here with real compilers for the three kinds of chip, and says what it prints
# on this computer. The results are checked in: only whoever changes a program needs the compilers.
#   CLANG=clang with the avr, riscv32 and thumb targets, LLD=ld.lld, ARM_GCC=arm-none-eabi-gcc
#   AVR_GCC=avr-gcc for the two bigger AVRs, with avr-libc's names for their registers
#   build.sh [folder] writes .elf files for every optimisation level there and changes nothing here
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
clang=${CLANG:-clang} lld=${LLD:-ld.lld} gcc=${ARM_GCC:-arm-none-eabi-gcc}
flags="-w -ffreestanding -fno-builtin -fno-tree-loop-distribute-patterns -nostdlib -I$here"
cflags="-w -ffreestanding -fno-builtin -I$here"
work=$(mktemp -d); trap 'rm -r "$work"' EXIT
arm() { "$gcc" -mcpu=cortex-m0 -mthumb "-$2" $flags -T "$here/arm.ld" -o "$3" "$here/$1.c" -lgcc; }
arm_clang() {
  "$clang" --target=thumbv6m-none-eabi "-$2" $cflags -c -o "$work/a.o" "$here/$1.c"
  "$gcc" -mcpu=cortex-m0 -mthumb -nostdlib -T "$here/arm.ld" -o "$3" "$work/a.o" -lgcc
}
riscv() {
  "$clang" --target=riscv32-none-elf -march=rv32imac_zicsr -mabi=ilp32 -mno-relax "-$2" $cflags -c -o "$work/r.o" "$here/$1.c"
  "$lld" -e 0 -T "$here/riscv.ld" -o "$3" "$work/r.o"
}
avr() { avr_chip atmega328p avr.ld "$@"; }
tiny() { avr_chip attiny85 tiny.ld "$@"; }
avr_chip() {
  "$clang" --target=avr "-mmcu=$1" "-$4" $cflags -c -o "$work/v.o" "$here/$3.c"
  "$lld" -e 0 -T "$here/$2" -o "$5" "$work/v.o"
}
if [ $# -gt 0 ]; then
  mkdir -p "$1"
  for o in O0 O1 O2 Os; do for f in arm arm_clang riscv avr; do "$f" arithmetic "$o" "$1/$f-$o.elf"; done; done
  exit
fi
for f in arm riscv avr; do
  "$f" arithmetic Os "$here/arithmetic-$f.elf"
  "$f" interrupts Os "$here/interrupts-$f.elf"
  "$f" buses Os "$here/buses-$f.elf"
done
tiny tiny Os "$here/tiny.elf"
for chip in 2560 32u4; do
  "${AVR_GCC:-avr-gcc}" "-mmcu=atmega$chip" -Os $flags -T "$here/big.ld" -o "$here/big-$chip.elf" "$here/big.c" -lgcc
done
# With PICO_SDK_PATH, and PICO_TOOLCHAIN_PATH for a compiler that has a C library.
if [ -n "${PICO_SDK_PATH:-}" ]; then
  cat > "$work/CMakeLists.txt" <<END
cmake_minimum_required(VERSION 3.13)
include($PICO_SDK_PATH/pico_sdk_init.cmake)
project(pico C CXX ASM)
pico_sdk_init()
add_executable(pico $here/pico.c)
target_link_libraries(pico pico_stdlib pico_multicore hardware_adc hardware_dma hardware_i2c hardware_pio hardware_pwm hardware_spi)
END
  cmake -S "$work" -B "$work/pico" -DPICO_BOARD=pico -DPICO_NO_PICOTOOL=1
  make -C "$work/pico"
  "${gcc%gcc}objcopy" --strip-debug "$work/pico/pico.elf" "$here/pico.elf"
fi
for n in "" -DNARROW; do
  "${HOST_CC:-cc}" -DHOST $n -O1 -w -o "$work/host" "$here/arithmetic.c"
  "$work/host" > "$here/arithmetic${n:+-avr}.txt"
done
