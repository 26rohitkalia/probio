/* Talks to other chips on the board, over I2C and SPI. It prints
 *   n        when nobody answers at 0x3D
 *   T####    the temperature register of an LM75 at 0x48
 *   E######  three bytes from a 24LC02 at 0x50, written there before and waited for
 *   A###     input 5 of an MCP3008
 *   .        at the end
 * and sends 0xA5 to a 74HC595, as fast as the chip can, and four bytes to a display at 0x3C. */
#include <stdint.h>
static void put(char c);
static void hex(uint16_t v, int8_t digits) {
  while (digits-- > 0) put("0123456789abcdef"[(uint8_t)(v >> (4 * digits)) & 15]);
}
/* Writes, then reads after another start. Says whether everything was acknowledged. */
static uint8_t i2c(uint8_t address, const uint8_t *w, uint8_t nw, uint8_t *r, uint8_t nr);

#if defined(__AVR__)
#define REG(a) (*(volatile uint8_t *)(a))
static void put(char c) { while (!(REG(0xC0) & 0x20)) {} REG(0xC6) = c; }
static uint8_t twi(uint8_t control) {
  REG(0xBC) = 0x84 | control;
  while (!(REG(0xBC) & 0x80)) {}
  return REG(0xB9) & 0xF8;
}
static uint8_t i2c(uint8_t address, const uint8_t *w, uint8_t nw, uint8_t *r, uint8_t nr) {
  uint8_t ok = 1;
  if (nw || !nr) {
    twi(0x20);
    REG(0xBB) = address << 1;
    ok = twi(0) == 0x18;
    while (ok && nw--) { REG(0xBB) = *w++; ok = twi(0) == 0x28; }
  }
  if (ok && nr) {
    twi(0x20);
    REG(0xBB) = address << 1 | 1;
    ok = twi(0) == 0x40;
    while (ok && nr--) { twi(nr ? 0x40 : 0); *r++ = REG(0xBB); }
  }
  REG(0xBC) = 0x94;
  while (REG(0xBC) & 0x10) {}
  return ok;
}
static uint8_t spi(uint8_t b) { REG(0x4E) = b; while (!(REG(0x4D) & 0x80)) {} return REG(0x4E); }
static void select(uint8_t chip, uint8_t on) { if (on) REG(0x25) &= ~(2 << chip); else REG(0x25) |= 2 << chip; }
static void fast(uint8_t on) { REG(0x4D) = on; } /* 8 MHz or 4 */
static void setup(void) {
  REG(0xC0) = 0x02; REG(0xC5) = 0; REG(0xC4) = 16; REG(0xC1) = 0x08; /* 115200 */
  REG(0xB8) = 12; REG(0xB9) = 0; /* 400 kHz */
  REG(0x25) = 0x06; REG(0x24) = 0x2E; REG(0x4C) = 0x50;
}

#elif defined(__ARM_ARCH_7M__) || defined(__ARM_ARCH_7EM__) /* an STM32F1 or an STM32F4 */
#define REG(a) (*(volatile uint32_t *)(a))
#define I2C(r) REG(0x40005400 + (r))
#ifdef __ARM_ARCH_7M__
#define USART 0x40013800
#define PORT_A 0x40010800
#define SET 16
#else
#define USART 0x40011000
#define PORT_A 0x40020000
#define SET 24
#endif
static void put(char c) { while (!(REG(USART) & 0x80)) {} REG(USART + 4) = (uint8_t)c; }
/* The flag, or that nobody answered. */
static uint8_t wait(uint32_t flag) { while (!(I2C(0x14) & (flag | 1 << 10))) {} return !(I2C(0x14) & 1 << 10); }
static uint8_t call(uint8_t to) {
  I2C(0) = 0x501; wait(1); I2C(0x10) = to;
  return wait(2);
}
static uint8_t i2c(uint8_t address, const uint8_t *w, uint8_t nw, uint8_t *r, uint8_t nr) {
  uint8_t ok = 1;
  while (I2C(0x18) & 2) {}
  I2C(0x14) = 0;
  if (nw || !nr) {
    if ((ok = call(address << 1))) (void)I2C(0x18);
    while (ok && nw--) if ((ok = wait(0x80))) I2C(0x10) = *w++;
    if (ok && w) ok = wait(4);
  }
  if (ok && nr) {
    ok = call(address << 1 | 1);
    /* The last byte is refused, and the bus let go of, while it comes in. */
    if (nr == 1) I2C(0) = 1;
    (void)I2C(0x18);
    if (nr == 1) I2C(0) = 0x201;
    while (ok && nr) {
      ok = wait(0x40);
      if (nr == 2) I2C(0) = 0x201;
      *r++ = I2C(0x10); nr--;
    }
  } else I2C(0) = 0x201;
  while (I2C(0) & 0x200) {}
  return ok;
}
static uint8_t spi(uint8_t b) { REG(0x4001300C) = b; while (!(REG(0x40013008) & 1)) {} return REG(0x4001300C); }
static void fast(uint8_t on) { REG(0x40013000) = 0x344 | (on ? 0 : 16); } /* as fast as it can, or an eighth of that */
static void select(uint8_t chip, uint8_t on) { REG(PORT_A + SET) = (on ? 0x10000 : 1) << (3 + chip); }
static void setup(void) {
#ifdef __ARM_ARCH_7M__
  REG(0x40021018) = 1 << 14 | 1 << 12 | 1 << 3 | 1 << 2; REG(0x4002101C) = 1 << 21;
  REG(PORT_A + SET) = 0x18;
  REG(PORT_A) = 0xB4B33444; REG(PORT_A + 4) = 0x444444B4; REG(0x40010C00) = 0xFF444444;
  REG(USART + 8) = 69; /* 115200 */
  I2C(4) = 8; I2C(0x1C) = 1 << 15 | 7; I2C(0x20) = 3; /* 380 kHz */
#else
  REG(0x40023830) = 3; REG(0x40023840) = 1 << 21; REG(0x40023844) = 1 << 4 | 1 << 12;
  REG(PORT_A + SET) = 0x18; REG(PORT_A + 0x20) = 0x55500000; REG(PORT_A + 0x24) = 0x70;
  REG(PORT_A) = 0xA808A940;
  REG(0x40020404) = 0xC0; REG(0x40020420) = 0x44000000; REG(0x40020400) = 0xA280;
  REG(USART + 8) = 139;
  I2C(4) = 16; I2C(0x1C) = 1 << 15 | 14; I2C(0x20) = 5;
#endif
  REG(USART + 12) = 0x2008;
  I2C(0) = 1; REG(0x40013000) = 0x344 | 16;
}

#elif defined(__arm__)
#define REG(a) (*(volatile uint32_t *)(a))
#define I2C(r) REG(0x40005400 + (r))
static void put(char c) { while (!(REG(0x4001381C) & 0x80)) {} REG(0x40013828) = (uint8_t)c; }
/* The flag, or that nobody answered. */
static uint8_t wait(uint32_t flag) { while (!(I2C(0x18) & (flag | 0x10))) {} return !(I2C(0x18) & 0x10); }
static uint8_t i2c(uint8_t address, const uint8_t *w, uint8_t nw, uint8_t *r, uint8_t nr) {
  uint8_t ok = 1;
  if (nw || !nr) {
    I2C(4) = address << 1 | (uint32_t)nw << 16 | 1 << 13 | (nr ? 0 : 1 << 25);
    while (ok && nw--) if ((ok = wait(2))) I2C(0x28) = *w++;
    if (ok && nr) ok = wait(1 << 6);
  }
  if (ok && nr) {
    I2C(4) = address << 1 | 1 << 10 | (uint32_t)nr << 16 | 1 << 13 | 1 << 25;
    while (ok && nr--) if ((ok = wait(4))) *r++ = I2C(0x24);
  }
  while (!(I2C(0x18) & 0x20)) {}
  if (I2C(0x18) & 0x10) ok = 0;
  I2C(0x1C) = 0x30;
  return ok;
}
static uint8_t spi(uint8_t b) {
  *(volatile uint8_t *)0x4001300C = b;
  while (!(REG(0x40013008) & 1)) {}
  return *(volatile uint8_t *)0x4001300C;
}
static void select(uint8_t chip, uint8_t on) { REG(0x48000018) = (on ? 0x10000 : 1) << (3 + chip); }
static void fast(uint8_t on) { REG(0x40013000) = 0x344 | (on ? 0 : 8); } /* 4 MHz or 2 */
static void setup(void) {
  REG(0x40021014) |= 0x00060000; REG(0x40021018) |= 0x5000; REG(0x4002101C) |= 1u << 21;
  REG(0x48000018) = 0x18; REG(0x48000020) = 0; REG(0x48000024) = 0x10;
  REG(0x48000000) = 0x2808A940; /* PA3 PA4 outputs, PA5 to PA7 and PA9 with a function */
  REG(0x48000404) = 0xC0; REG(0x48000420) = 0x11000000; REG(0x48000400) = 0xA000;
  REG(0x4001380C) = 69; REG(0x40013800) = 9; /* 115200 */
  I2C(0x10) = 0x00310309; I2C(0) = 1; /* 400 kHz */
  REG(0x40013004) = 0x1700; fast(0);
}

#else
#define REG(a) (*(volatile uint32_t *)(a))
static void put(char c) { while (!(REG(0x40003008) & 1)) {} REG(0x4000300C) = (uint8_t)c; }
static uint8_t idle(void) { while (!(REG(0x40005004) & 1)) {} return !(REG(0x40005004) & 2); }
static uint8_t out(uint8_t b) { REG(0x40005008) = b; return idle(); }
static uint8_t i2c(uint8_t address, const uint8_t *w, uint8_t nw, uint8_t *r, uint8_t nr) {
  uint8_t ok = 1;
  if (nw || !nr) {
    REG(0x40005000) = 3; idle();
    ok = out(address << 1);
    while (ok && nw--) ok = out(*w++);
  }
  if (ok && nr) {
    REG(0x40005000) = 3; idle();
    ok = out(address << 1 | 1);
    while (ok && nr--) { REG(0x40005000) = nr ? 25 : 9; idle(); *r++ = REG(0x40005008); }
  }
  REG(0x40005000) = 5; idle();
  return ok;
}
static uint8_t spi(uint8_t b) { REG(0x40004008) = b; while (!(REG(0x40004004) & 1)) {} return REG(0x40004008); }
static void select(uint8_t chip, uint8_t on) { if (on) REG(0x40000004) &= ~(4 << chip); else REG(0x40000004) |= 4 << chip; }
static void fast(uint8_t on) { REG(0x40004000) = 1 | (on ? 1 : 4) << 8; } /* 8 MHz or 2 */
static void setup(void) {
  REG(0x40003004) = 139; REG(0x40003000) = 1;
  REG(0x40000004) = 0xC; REG(0x40000000) = 0xC;
  REG(0x40005000) = 1; fast(0);
}
#endif

int main(void) {
  static const uint8_t line[] = {0x10, 0x5A, 0xC3, 0x01};
  static const uint8_t on[] = {0, 0xAF, 0xA1, 0xC8, 0xB0, 0x00, 0x10}, dots[] = {0x40, 0xFF, 0x81, 0x81, 0xFF};
  uint8_t got[3], zero = 0, high;
  setup();
  if (!i2c(0x3D, 0, 0, 0, 0)) put('n');
  if (i2c(0x48, &zero, 1, got, 2)) { put('T'); hex(got[0] << 8 | got[1], 4); }
  if (i2c(0x50, line, 4, 0, 0)) {
    while (!i2c(0x50, line, 1, got, 3)) {}
    put('E'); hex(got[0], 2); hex(got[1], 2); hex(got[2], 2);
  }
  i2c(0x3C, on, 7, 0, 0);
  i2c(0x3C, dots, 5, 0, 0);
  select(1, 1); spi(1); high = spi(0xD0); got[0] = spi(0); select(1, 0);
  put('A'); hex((high & 3) << 8 | got[0], 3);
  fast(1); select(0, 1); spi(0xA5); select(0, 0);
  put('.');
  for (;;) {}
}
#include "start.h"
