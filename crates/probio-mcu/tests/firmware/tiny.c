/* An ATtiny85: PWM on PB0 that follows the voltage on PB2, PB1 switched over by every overflow of
 * the timer, and PB4 by a button on PB3. Everything happens in interrupts. */
#include <stdint.h>
#define REG(a) (*(volatile uint8_t *)(0x20 + (a)))
#define ISR(n) __attribute__((signal, used)) void __vector_##n(void)
ISR(2) { if (!(REG(0x16) & 8)) REG(0x16) = 0x10; }
ISR(5) { REG(0x16) = 0x02; }
ISR(8) { REG(0x29) = REG(0x05); REG(0x06) |= 0x40; }
static uint8_t untouched[200];
int main(void) {
  for (uint8_t i = 0; i < 200; i++) untouched[i] = i; /* far enough to meet an ATmega's registers */
  REG(0x17) = 0x13; REG(0x18) = 0x08;
  REG(0x2A) = 0x83; REG(0x33) = 2; REG(0x39) = 0x02;
  REG(0x15) = 0x08; REG(0x3B) = 0x20;
  REG(0x07) = 0x21; REG(0x06) = 0xCC;
  __asm__("sei");
  for (;;) {
    REG(0x35) = 0x20;
    __asm__("sleep");
    for (uint8_t i = 0; i < 200; i++) if (((volatile uint8_t *)untouched)[i] != i) for (;;) __asm__("cli");
  }
}
#define J(n) " rjmp __vector_" #n "\n"
#define B " rjmp bad\n"
#define HANDLERS " rjmp go\n" B J(2) B B J(5) B B J(8) B B B B B B "go:\n"
__attribute__((used)) void bad(void) { for (;;) {} }
#include "start.h"
