/* What a Cortex-M4 can do and a Cortex-M3 mostly can't: floating point, several small numbers at
 * once, and products with sums. Each instruction is compared with the same in plain C. It prints a
 * checksum of the floating point, which must be that of the computer that builds it, the names of
 * the instructions that differ from the C, and a dot. Build with build.sh. */
#include <stdint.h>
#ifdef HOST
#include <stdio.h>
static void put(char c) { putchar(c); }
#else
#define REG(a) (*(volatile uint32_t *)(a))
static void put(char c) { while (!(REG(0x40011000) & 0x80)) {} REG(0x40011004) = (uint8_t)c; }
#endif
static void say(const char *s) { while (*s) put(*s++); }
static uint32_t sum = 2166136261UL;
static void mix(uint32_t v) { sum = (uint32_t)((sum ^ v) * 16777619UL) ^ (sum >> 15); }
static uint32_t seed = 987654321;
static uint32_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed; }
static const uint32_t EDGES[] = {0, 1, 0x7F, 0x80, 0xFF, 0x7FFF, 0x8000, 0xFFFF, 0x7FFFFFFF, 0x80000000, 0x80008000, 0x7FFF7FFF, 0xFFFFFFFF, 0x80808080, 0x7F7F7F7F, 0x12345678};
static uint32_t pick(uint8_t i) { return i < 16 ? EDGES[i] : rnd(); }

static uint32_t bits(float f) { union { float f; uint32_t u; } v = {f}; return f != f ? 0x7FC00000 : v.u; }
static float of(uint32_t u) { union { uint32_t u; float f; } v = {u}; return v.f; }
#define NOINLINE __attribute__((noinline))
static NOINLINE float poly(float a, float b, float c, float d, float e, float f, float g, float h) {
  return a + b * c - d / (e + 1.5f) + f * g - h;
}
static NOINLINE void floats(float a, float b) {
  mix(bits(a + b)); mix(bits(a - b)); mix(bits(a * b)); mix(bits(a / b)); mix(bits(-(a * b)));
  mix(bits(__builtin_fabsf(a))); mix(bits(__builtin_sqrtf(__builtin_fabsf(b))));
  mix(bits(__builtin_fmaf(a, b, 0.1f))); mix(bits(__builtin_fmaf(-a, b, b))); mix(bits(__builtin_fmaf(a, b, -a)));
  mix((a < b) | (a <= b) << 1 | (a > b) << 2 | (a == b) << 3 | (a != b) << 4 | __builtin_isunordered(a, b) << 5);
  mix(bits(poly(a, b, a, b, a, b, a, b))); mix(bits(a > b ? a : b)); mix(bits(a * 0.5f + 31.0f));
}
static NOINLINE void convert(uint32_t u) {
  float s = (float)(int32_t)u, x = (float)(u & 0xFFFFFF) / 1024.0f;
  mix(bits((float)u)); mix(bits(s)); mix((uint32_t)(int32_t)x); mix((uint32_t)x); mix((uint32_t)(int32_t)-x);
  mix((uint32_t)(int32_t)(x * 256.0f)); mix(bits((float)(int32_t)u / 65536.0f)); mix(bits((float)(int16_t)u / 256.0f));
}
static float field[12];
static NOINLINE float filter(const float *c, int n) {
  float r = 0;
  for (int i = 0; i < n; i++) { field[i % 12] = field[(i + 5) % 12] * 0.9f + c[i % 3]; r += field[i % 12]; }
  return r;
}

#ifndef HOST
#define IN2(op, a, b) ({ uint32_t r_; __asm__(op " %0, %1, %2" : "=r"(r_) : "r"(a), "r"(b)); r_; })
#define IN3(op, a, b, c) ({ uint32_t r_; __asm__(op " %0, %1, %2, %3" : "=r"(r_) : "r"(a), "r"(b), "r"(c)); r_; })
#define IN1(op, a) ({ uint32_t r_; __asm__(op ", %1" : "=r"(r_) : "r"(a)); r_; })
#define LONG(op, a, b, c) ({ uint64_t r_ = (c); __asm__(op " %Q0, %R0, %1, %2" : "+r"(r_) : "r"(a), "r"(b)); r_; })
#define SEL(op, a, b) ({ uint32_t r_; __asm__(op " %0, %1, %2\n sel %0, %1, %2" : "=&r"(r_) : "r"(a), "r"(b)); r_; })
static uint8_t wrong[80], shown;
static void same(uint8_t n, const char *name, uint64_t got, uint64_t want) {
  if (got != want && !wrong[n]) { wrong[n] = 1; put(' '); say(name); }
}
#define SAME(op, got, want) same(__COUNTER__, op, got, want)
static int32_t lo(uint32_t v) { return (int16_t)v; }
static int32_t hi(uint32_t v) { return (int16_t)(v >> 16); }
static uint32_t two(int32_t h, int32_t l) { return (uint32_t)h << 16 | (l & 0xFFFF); }
static int32_t cut(int64_t v, int64_t from, int64_t to) { return v < from ? from : v > to ? to : v; }
static int32_t s16(int32_t v) { return cut(v, -32768, 32767); }
static int32_t s32(int64_t v) { return cut(v, INT32_MIN, INT32_MAX); }
#define EACH8(type, expr) ({ uint32_t r_ = 0; for (int k = 0; k < 4; k++) { int32_t x = (type)(a >> 8 * k), y = (type)(b >> 8 * k); r_ |= (uint32_t)((expr) & 0xFF) << 8 * k; } r_; })
static NOINLINE void sums(uint32_t a, uint32_t b) {
  SAME("sadd16", IN2("sadd16", a, b), two(hi(a) + hi(b), lo(a) + lo(b)));
  SAME("ssub16", IN2("ssub16", a, b), two(hi(a) - hi(b), lo(a) - lo(b)));
  SAME("sasx", IN2("sasx", a, b), two(hi(a) + lo(b), lo(a) - hi(b)));
  SAME("ssax", IN2("ssax", a, b), two(hi(a) - lo(b), lo(a) + hi(b)));
  SAME("qadd16", IN2("qadd16", a, b), two(s16(hi(a) + hi(b)), s16(lo(a) + lo(b))));
  SAME("qsub16", IN2("qsub16", a, b), two(s16(hi(a) - hi(b)), s16(lo(a) - lo(b))));
  SAME("shadd16", IN2("shadd16", a, b), two((hi(a) + hi(b)) >> 1, (lo(a) + lo(b)) >> 1));
  SAME("uhadd16", IN2("uhadd16", a, b), two(((a >> 16) + (b >> 16)) >> 1, ((a & 0xFFFF) + (b & 0xFFFF)) >> 1));
  SAME("uqsub16", IN2("uqsub16", a, b), two(cut((int32_t)(a >> 16) - (int32_t)(b >> 16), 0, 65535), cut((int32_t)(a & 0xFFFF) - (int32_t)(b & 0xFFFF), 0, 65535)));
  SAME("sadd8", IN2("sadd8", a, b), EACH8(int8_t, x + y));
  SAME("qadd8", IN2("qadd8", a, b), EACH8(int8_t, cut(x + y, -128, 127)));
  SAME("uqadd8", IN2("uqadd8", a, b), EACH8(uint8_t, cut(x + y, 0, 255)));
  SAME("uqsub8", IN2("uqsub8", a, b), EACH8(uint8_t, cut(x - y, 0, 255)));
  SAME("uhsub8", IN2("uhsub8", a, b), EACH8(uint8_t, (x - y) >> 1));
  SAME("usub8 sel", SEL("usub8", a, b), EACH8(uint8_t, x >= y ? x : y));
  SAME("ssub8 sel", SEL("ssub8", a, b), EACH8(int8_t, x >= y ? x : y));
  SAME("uadd8 sel", SEL("uadd8", a, b), EACH8(uint8_t, x + y > 255 ? x : y));
  SAME("qadd", IN2("qadd", a, b), (uint32_t)s32((int64_t)(int32_t)a + (int32_t)b));
  SAME("qsub", IN2("qsub", a, b), (uint32_t)s32((int64_t)(int32_t)a - (int32_t)b));
  SAME("qdadd", IN2("qdadd", a, b), (uint32_t)s32((int64_t)(int32_t)a + s32(2 * (int64_t)(int32_t)b)));
  SAME("qdsub", IN2("qdsub", a, b), (uint32_t)s32((int64_t)(int32_t)a - s32(2 * (int64_t)(int32_t)b)));
  SAME("pkhbt", IN2("pkhbt", a, b), a & 0xFFFF | b & 0xFFFF0000);
  SAME("pkhtb", ({ uint32_t r_; __asm__("pkhtb %0, %1, %2, asr #4" : "=r"(r_) : "r"(a), "r"(b)); r_; }), a & 0xFFFF0000 | b >> 4 & 0xFFFF);
  SAME("sxtab", IN2("sxtab", a, b), a + (int8_t)b);
  SAME("uxtah", IN2("uxtah", a, b), a + (uint16_t)b);
  SAME("sxtb16", IN1("sxtb16 %0", a), two((int8_t)(a >> 16), (int8_t)a));
  SAME("uxtab16", IN2("uxtab16", a, b), two((a >> 16) + (uint8_t)(b >> 16), a + (uint8_t)b));
  SAME("usad8", IN2("usad8", a, b), ({ uint32_t r = 0; for (int k = 0; k < 32; k += 8) { int d = (int)(a >> k & 255) - (int)(b >> k & 255); r += d < 0 ? -d : d; } r; }));
}
static NOINLINE void products(uint32_t a, uint32_t b, uint32_t c) {
  int64_t sa = (int32_t)a, sb = (int32_t)b;
  uint64_t l = (uint64_t)c << 32 | a;
  SAME("smulbb", IN2("smulbb", a, b), (uint32_t)(lo(a) * lo(b)));
  SAME("smultb", IN2("smultb", a, b), (uint32_t)(hi(a) * lo(b)));
  SAME("smlabt", IN3("smlabt", a, b, c), (uint32_t)(lo(a) * hi(b)) + c);
  SAME("smulwb", IN2("smulwb", a, b), (uint32_t)(sa * lo(b) >> 16));
  SAME("smlawt", IN3("smlawt", a, b, c), (uint32_t)(sa * hi(b) >> 16) + c);
  SAME("smuad", IN2("smuad", a, b), (uint32_t)(lo(a) * lo(b)) + (uint32_t)(hi(a) * hi(b)));
  SAME("smuadx", IN2("smuadx", a, b), (uint32_t)(lo(a) * hi(b)) + (uint32_t)(hi(a) * lo(b)));
  SAME("smusd", IN2("smusd", a, b), (uint32_t)(lo(a) * lo(b)) - (uint32_t)(hi(a) * hi(b)));
  SAME("smlad", IN3("smlad", a, b, c), (uint32_t)(lo(a) * lo(b)) + (uint32_t)(hi(a) * hi(b)) + c);
  SAME("smlsdx", IN3("smlsdx", a, b, c), (uint32_t)(lo(a) * hi(b)) - (uint32_t)(hi(a) * lo(b)) + c);
  SAME("smmul", IN2("smmul", a, b), (uint32_t)(sa * sb >> 32));
  SAME("smmulr", IN2("smmulr", a, b), (uint32_t)(sa * sb + 0x80000000LL >> 32));
  SAME("smmla", IN3("smmla", a, b, c), (uint32_t)(sa * sb >> 32) + c);
  SAME("smmls", IN3("smmls", a, b, c), (uint32_t)(((uint64_t)c << 32) - (uint64_t)(sa * sb) >> 32));
  SAME("mls", IN3("mls", a, b, c), c - a * b);
  SAME("smlal", LONG("smlal", a, b, l), l + (uint64_t)(sa * sb));
  SAME("umlal", LONG("umlal", a, b, l), l + (uint64_t)a * b);
  SAME("umaal", LONG("umaal", a, b, l), (uint64_t)a * b + a + c);
  SAME("smlalbt", LONG("smlalbt", a, b, l), l + (int64_t)(lo(a) * hi(b)));
  SAME("smlald", LONG("smlald", a, b, l), l + (int64_t)lo(a) * lo(b) + (int64_t)hi(a) * hi(b));
  SAME("smlsld", LONG("smlsld", a, b, l), l + (int64_t)lo(a) * lo(b) - (int64_t)hi(a) * hi(b));
}
static NOINLINE void pieces(uint32_t a, uint32_t b) {
  uint32_t r, n = b & 31;
  SAME("ssat", IN1("ssat %0, #9", a), (uint32_t)cut((int32_t)a, -256, 255));
  SAME("usat", IN1("usat %0, #9", a), (uint32_t)cut((int32_t)a, 0, 511));
  __asm__("ssat %0, #12, %1, asr #5" : "=r"(r) : "r"(a)); SAME("ssat asr", r, (uint32_t)cut((int32_t)a >> 5, -2048, 2047));
  SAME("ssat16", IN1("ssat16 %0, #6", a), two(cut(hi(a), -32, 31), cut(lo(a), -32, 31)));
  __asm__("sbfx %0, %1, #5, #11" : "=r"(r) : "r"(a)); SAME("sbfx", r, (uint32_t)((int32_t)(a << 16) >> 21));
  __asm__("ubfx %0, %1, #5, #11" : "=r"(r) : "r"(a)); SAME("ubfx", r, a >> 5 & 0x7FF);
  r = b; __asm__("bfi %0, %1, #7, #9" : "+r"(r) : "r"(a)); SAME("bfi", r, b & ~(0x1FF << 7) | (a & 0x1FF) << 7);
  r = b; __asm__("bfc %0, #3, #20" : "+r"(r)); SAME("bfc", r, b & ~(0xFFFFF << 3));
  SAME("rbit", IN1("rbit %0", a), ({ uint32_t v = 0; for (int k = 0; k < 32; k++) v |= (a >> k & 1) << (31 - k); v; }));
  SAME("rev16", IN1("rev16.w %0", a), (a & 0xFF00FF) << 8 | a >> 8 & 0xFF00FF);
  SAME("revsh", IN1("revsh.w %0", a), (uint32_t)(int16_t)((a & 0xFF) << 8 | a >> 8 & 0xFF));
  SAME("ror", IN2("ror.w", a, n), n ? a >> n | a << (32 - n) : a);
  __asm__("rrxs %0, %1\n adc %0, %0, #0" : "=r"(r) : "r"(a) : "cc"); (void)r;
  __asm__("adds %0, %1, %2\n rrx %0, %0" : "=r"(r) : "r"(a), "r"(b) : "cc"); SAME("rrx", r, ((uint64_t)a + b) >> 1);
  __asm__("subs %0, %1, %2\n sbc %0, %1, %2, lsr #3" : "=&r"(r) : "r"(a), "r"(b) : "cc"); SAME("sbc", r, a - (b >> 3) - (a < b));
  __asm__("rsb %0, %1, %2, lsl #4" : "=r"(r) : "r"(a), "r"(b)); SAME("rsb", r, (b << 4) - a);
  __asm__("orn %0, %1, %2, asr #9" : "=r"(r) : "r"(a), "r"(b)); SAME("orn", r, a | ~(uint32_t)((int32_t)b >> 9));
  __asm__("addw %0, %1, #2741\n subw %0, %0, #1000" : "=r"(r) : "r"(a)); SAME("addw", r, a + 1741);
  __asm__("movw %0, #0xA5C3\n movt %0, #0x1234" : "=r"(r)); SAME("movt", r, 0x1234A5C3);
  __asm__("cmp %1, %2\n ittee lo\n movlo %0, #1\n addlo %0, %0, #1\n movhs %0, #7\n addhs %0, %1, #3" : "=&r"(r) : "r"(a), "r"(b) : "cc");
  SAME("it", r, a < b ? 2 : a + 3);
  /* A half and a word from odd addresses, both ways through the memory. */
  static uint8_t room[24];
  __asm__("str %1, [%2, #1]\n strh %1, [%2, #7]\n ldr %0, [%2, #1]" : "=&r"(r) : "r"(a), "r"(room) : "memory"); SAME("ldr odd", r, a);
  __asm__("ldrsh %0, [%1, #7]" : "=r"(r) : "r"(room) : "memory"); SAME("ldrsh odd", r, (uint32_t)lo(a));
  uint32_t *at = (uint32_t *)room, x, y;
  __asm__("strd %3, %4, [%2, #8]!\n ldrd %0, %1, [%2], #-8" : "=&r"(x), "=&r"(y), "+r"(at) : "r"(a), "r"(b) : "memory");
  SAME("ldrd", (uint64_t)x << 32 | y, (uint64_t)a << 32 | b); SAME("ldrd back", (uint32_t)at, (uint32_t)room);
  do __asm__("ldrex %0, [%2]\n add %0, %0, %3\n strex %1, %0, [%2]" : "=&r"(x), "=&r"(y) : "r"(room + 8), "r"(b) : "memory"); while (y);
  SAME("ldrex", *(volatile uint32_t *)(room + 8), a + b);
  __asm__("strex %0, %1, [%2]" : "=&r"(y) : "r"(a), "r"(room + 8) : "memory"); SAME("strex", y, 1);
  /* One bit with an address of its own. */
  volatile uint32_t *bit = (volatile uint32_t *)(0x22000000 + ((uint32_t)room - 0x20000000) * 32 + 4 * n);
  *bit = 1; SAME("bit set", *(volatile uint32_t *)room, *(volatile uint32_t *)room | 1u << n); SAME("bit", *bit, 1); *bit = 0; SAME("bit clear", *(volatile uint32_t *)room >> n & 1, 0);
}
#endif

static NOINLINE void work(void) {
  for (int i = 0; i < 24; i++) for (int j = 0; j < 24; j++) {
    static const uint32_t SOME[] = {0, 0x80000000, 0x3F800000, 0xBF800000, 0x7F800000, 0xFF800000, 0x7FC00000, 0x00800000, 0x00000001, 0x7F7FFFFF, 0x3EAAAAAB, 0xC2F6E979};
    floats(of(i < 12 ? SOME[i] : rnd()), of(j < 12 ? SOME[j] : rnd()));
  }
  for (int i = 0; i < 60; i++) convert(pick(i));
  static const float c[] = {0.25f, -1.75f, 3.1f};
  mix(bits(filter(c, 100)));
  for (int i = 28; i >= 0; i -= 4) put("0123456789abcdef"[sum >> i & 15]);
#ifndef HOST
  for (int i = 0; i < 24; i++) for (int j = 0; j < 24; j++) { uint32_t a = pick(i), b = pick(j); sums(a, b); products(a, b, rnd()); pieces(a, b); }
#endif
  put('.');
}
int main(void) {
#ifndef HOST
  REG(0x40023844) = 1 << 4; REG(0x40011008) = 16; REG(0x4001100C) = 0x200C;
  REG(0xE000ED88) = 0xF << 20;
  __asm__("dsb\n isb");
#endif
  work();
#ifndef HOST
  for (;;) {}
#endif
  return 0;
}
#ifndef HOST
#include "start.h"
#endif
