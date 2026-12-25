/* Arithmetic, memory and control flow, each reduced to a checksum. The same source runs on the
 * computer that builds it: a core that prints anything else executes some instruction wrongly.
 * Build with build.sh. */
#include <stdint.h>

/* An 8-bit chip leaves out what its compiler can only do with a library. */
#ifdef __AVR__
#define NARROW
#endif

#ifdef HOST
#include <stdio.h>
static void put(char c) { putchar(c); }
static void uart_on(void) {}
#elif defined(__AVR__)
#define REG(a) (*(volatile uint8_t *)(a))
static void uart_on(void) {
  REG(0xC0) = 0x02; /* UCSR0A = U2X0, as Arduino writes it */
  REG(0xC5) = 0;
  REG(0xC4) = 0;
  REG(0xC1) = 0x08;
}
static void put(char c) {
  while (!(REG(0xC0) & 0x20)) {}
  REG(0xC6) = (uint8_t)c;
}
#elif defined(__ARM_ARCH_7M__) || defined(__ARM_ARCH_7EM__)
#define REG(a) (*(volatile uint32_t *)(a))
#ifdef __ARM_ARCH_7M__ /* an STM32F1, or else an STM32F4 */
#define USART 0x40013800
#else
#define USART 0x40011000
#endif
static void uart_on(void) {
#ifdef __ARM_ARCH_7M__
  REG(0x40021018) = 1 << 14 | 1 << 2;
  REG(0x40010804) = 0x444444B4;
#else
  REG(0x40023844) = 1 << 4;
  REG(0xE000ED88) = 0xF << 20;
#endif
  REG(USART + 8) = 16;
  REG(USART + 12) = 0x200C;
}
static void put(char c) {
  while (!(REG(USART) & 0x80)) {}
  REG(USART + 4) = (uint8_t)c;
}
#elif defined(__arm__)
#define REG(a) (*(volatile uint32_t *)(a))
static void uart_on(void) {
  REG(0x4001380C) = 16;
  REG(0x40013800) = 0x0D;
}
static void put(char c) {
  while (!(REG(0x4001381C) & 0x80)) {}
  REG(0x40013828) = (uint8_t)c;
}
#else
#define REG(a) (*(volatile uint32_t *)(a))
static void uart_on(void) {
  REG(0x40003004) = 16;
  REG(0x40003000) = 1;
}
static void put(char c) {
  while (!(REG(0x40003008) & 1)) {}
  REG(0x4000300C) = (uint8_t)c;
}
#endif

static uint32_t sum;
static void mix(uint32_t v) { sum = (uint32_t)((sum ^ v) * 16777619UL) ^ (sum >> 15); }
static void line(char name) {
  put(name);
  for (int8_t i = 28; i >= 0; i -= 4) put("0123456789abcdef"[(sum >> i) & 15]);
  put('\n');
  sum = 2166136261UL;
}

static uint32_t seed = 12345;
static uint32_t rnd(void) {
  seed ^= seed << 13;
  seed ^= seed >> 17;
  seed ^= seed << 5;
  return seed;
}
/* Values at the edges, where carries and signs go wrong, and random ones. */
static const uint32_t EDGES[] = {0, 1, 0x7F, 0x80, 0xFF, 0x7FFF, 0x8000, 0xFFFF, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFE, 0xFFFFFFFF};
static uint32_t pick(uint8_t i) { return i < 12 ? EDGES[i] : rnd(); }

#define NOINLINE __attribute__((noinline))
static NOINLINE uint32_t udiv(uint32_t a, uint32_t b, uint32_t *rem) {
  uint32_t q = 0, r = 0;
  for (int8_t i = 31; i >= 0; i--) {
    r = (r << 1) | ((a >> 31) & 1);
    a <<= 1;
    q <<= 1;
    if (r >= b) { r -= b; q |= 1; }
  }
  *rem = r;
  return q;
}
#ifdef NARROW
/* The compiler's own helpers have a private calling convention. */
#define DIV(a, b, r) udiv(a, b, r)
#else
#define DIV(a, b, r) (*(r) = (a) % (b), (a) / (b))
#endif

static NOINLINE void words(uint32_t a, uint32_t b) {
  uint8_t n = b & 31;
  mix(a + b); mix(a - b); mix(a & b); mix(a | b); mix(a ^ b); mix(~a); mix(a & ~b);
  mix(a << n); mix(a >> n); mix((uint32_t)((int32_t)a >> n));
  mix((a >> n) | (a << ((32 - n) & 31)));
  mix((uint32_t)(0 - a));
  mix((uint32_t)(a * b));
  mix((a < b) | (a <= b) << 1 | (a > b) << 2 | (a >= b) << 3 | (a == b) << 4);
  mix(((int32_t)a < (int32_t)b) | ((int32_t)a <= (int32_t)b) << 1 | ((int32_t)a > (int32_t)b) << 2 | ((int32_t)a >= (int32_t)b) << 3 | ((int32_t)a < 0) << 4);
}
static NOINLINE void small(uint32_t a, uint32_t b) {
  uint8_t x = a, y = b;
  uint16_t s = a >> 8, t = b >> 8;
  mix((uint8_t)(x + y)); mix((uint8_t)(x - y)); mix((uint16_t)(x * (uint16_t)y));
  mix((uint16_t)((int16_t)(int8_t)x * (int16_t)(int8_t)y));
  mix((uint16_t)((int16_t)(int8_t)x * (int16_t)y));
  mix((uint8_t)(x << (y & 7))); mix((uint8_t)(x >> (y & 7))); mix((uint8_t)((int8_t)x >> (y & 7)));
  mix((uint8_t)((x << 4) | (x >> 4)));
  mix(((int8_t)x < (int8_t)y) | (x < y) << 1 | ((int8_t)x < 0) << 2);
  mix((uint16_t)(s + t)); mix((uint16_t)(s - t)); mix((uint16_t)((uint32_t)s * t));
  mix((uint32_t)s * t);
  mix((uint32_t)((int32_t)(int16_t)s * (int16_t)t));
  mix(((int16_t)s < (int16_t)t) | (s < t) << 1);
  mix((uint32_t)(int32_t)(int16_t)s); mix((uint32_t)(int32_t)(int8_t)x);
  mix((uint16_t)(s + 63)); mix((uint16_t)(s - 63));
}
static NOINLINE void wide(uint32_t a, uint32_t b) {
  uint64_t p = ((uint64_t)a << 32) | b, q = ((uint64_t)b << 32) | (a ^ 0x5A5A5A5AUL);
  uint64_t r = p + q; mix((uint32_t)r); mix((uint32_t)(r >> 32));
  r = p - q; mix((uint32_t)r); mix((uint32_t)(r >> 32));
  mix((p < q) | ((int64_t)p < (int64_t)q) << 1 | (p == q) << 2);
#ifndef NARROW
  r = (uint64_t)a * b; mix((uint32_t)r); mix((uint32_t)(r >> 32));
  r = (uint64_t)((int64_t)(int32_t)a * (int32_t)b); mix((uint32_t)(r >> 32));
  r = (uint64_t)((int64_t)(int32_t)a * (int64_t)(uint64_t)b); mix((uint32_t)(r >> 32));
#endif
}
static NOINLINE void division(uint32_t a, uint32_t b) {
  uint32_t r;
  if (!b) b = 7;
  mix(DIV(a, b, &r)); mix(r);
  mix(DIV(a, 10, &r)); mix(r);
  mix(DIV(a, (b & 0xFF) + 1, &r)); mix(r);
#ifndef NARROW
  if (!(a == 0x80000000UL && b == 0xFFFFFFFFUL)) {
    mix((uint32_t)((int32_t)a / (int32_t)b)); mix((uint32_t)((int32_t)a % (int32_t)b));
  }
#endif
}

struct record { uint8_t kind; int8_t delta; uint16_t half; int16_t shalf; uint32_t word; };
static struct record table[9];
static uint8_t bytes[41];
static uint32_t started = 0xCAFEF00D; /* .data: has to be copied from flash */
static NOINLINE void memory(void) {
  mix(started);
  for (uint8_t i = 0; i < 9; i++) {
    uint32_t v = rnd();
    table[i].kind = v; table[i].delta = v >> 8; table[i].half = v >> 4; table[i].shalf = v >> 12; table[i].word = v;
  }
  for (int8_t i = 8; i >= 0; i--) {
    struct record *p = &table[(uint8_t)(i * 5) % 9];
    mix(p->kind); mix((uint32_t)(int32_t)p->delta); mix(p->half); mix((uint32_t)(int32_t)p->shalf); mix(p->word);
  }
  for (uint8_t i = 0; i < 41; i++) bytes[i] = (uint8_t)(i * 7);
  for (uint8_t i = 40; i > 3; i--) bytes[i] ^= bytes[i - 3];
  for (uint8_t i = 0; i < 41; i++) mix(bytes[i]);
}

static NOINLINE uint32_t choose(uint8_t k, uint32_t v) {
  switch (k) {
    case 0: return v + 1;
    case 1: return v ^ 0x1234;
    case 2: return v << 3;
    case 3: return ~v;
    case 4: return v >> 5;
    case 5: return v * 3;
    case 6: return v - 99;
    case 7: return v | 0x10000;
    default: return 0;
  }
}
static NOINLINE uint32_t twice(uint32_t v) { return v * 2; }
static NOINLINE uint32_t less(uint32_t v) { return v - 5; }
static uint32_t (*const volatile CALLS[])(uint32_t) = {twice, less, twice};
static NOINLINE uint32_t deep(uint8_t n, uint32_t a, uint32_t b, uint32_t c, uint32_t d, uint32_t e, uint32_t f) {
  if (!n) return a ^ b ^ c ^ d ^ e ^ f;
  return deep(n - 1, b, c, d, e, f, a + n) + (a ^ n);
}
static NOINLINE void flow(void) {
  for (uint8_t k = 0; k < 10; k++) mix(choose(k, rnd()));
  for (uint8_t k = 0; k < 9; k++) mix(CALLS[(uint8_t)(k & 1) + (k > 6)](rnd()));
  mix(deep(9, 1, 2, 3, 4, 5, 6));
  uint32_t n = 27, steps = 0;
  while (n != 1) { n = (n & 1) ? n * 3 + 1 : n >> 1; steps++; }
  mix(steps);
}

int main(void) {
  uart_on();
  sum = 2166136261UL;
  for (uint8_t i = 0; i < 15; i++)
    for (uint8_t j = 0; j < 15; j++) words(pick(i), pick(j));
  line('w');
  for (uint8_t i = 0; i < 15; i++)
    for (uint8_t j = 0; j < 15; j++) small(pick(i) ^ pick(j) << 8, pick(j));
  line('s');
  for (uint8_t i = 0; i < 15; i++)
    for (uint8_t j = 0; j < 15; j++) wide(pick(i), pick(j));
  line('l');
  for (uint8_t i = 0; i < 40; i++) division(pick(i % 14), pick((uint8_t)(i * 5) % 14));
  line('d');
  memory();
  line('m');
  flow();
  line('f');
  put('.');
#ifndef HOST
  for (;;) {}
#endif
  return 0;
}

#ifndef HOST
#include "start.h"
#endif
