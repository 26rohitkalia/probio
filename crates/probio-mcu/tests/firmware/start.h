/* What runs before main, in place of a C library. HANDLERS are the vectors after the first. */
void *memcpy(void *d, const void *s, __SIZE_TYPE__ n) { uint8_t *p = d; const uint8_t *q = s; while (n--) *p++ = *q++; return d; }
void *memset(void *d, int c, __SIZE_TYPE__ n) { uint8_t *p = d; while (n--) *p++ = (uint8_t)c; return d; }
extern uint8_t DATA_FROM[], DATA_START[], DATA_END[], BSS_START[], BSS_END[];
#ifdef __AVR__
#define FLASH_BYTE(p) ({ uint8_t b_; __asm__("lpm %0, Z" : "=r"(b_) : "z"(p)); b_; })
/* An 8-bit chip has no 32-bit multiplication: the compiler calls this. */
uint32_t __mulsi3(uint32_t a, uint32_t b) {
  uint32_t r = 0;
  while (b) { if (b & 1) r += a; a <<= 1; b >>= 1; }
  return r;
}
#else
#define FLASH_BYTE(p) (*(p))
#endif
__attribute__((noreturn, used)) void start(void) {
  const uint8_t *from = DATA_FROM;
  for (volatile uint8_t *p = DATA_START; p < DATA_END; p++, from++) *p = FLASH_BYTE(from);
  for (volatile uint8_t *p = BSS_START; p < BSS_END; p++) *p = 0;
  main();
  for (;;) {}
}
#if defined(__arm__)
extern uint8_t STACK_TOP[];
#if defined(__ARM_ARCH_7M__) || defined(__ARM_ARCH_7EM__)
#define VECTOR_COUNT 112
#else
#define VECTOR_COUNT 48
#endif
#ifndef HANDLERS
#define HANDLERS
#endif
__attribute__((section(".vectors"), used)) void *const VECTORS[VECTOR_COUNT] = {STACK_TOP, (void *)start, HANDLERS};
#elif defined(__AVR__)
#ifndef HANDLERS
#define HANDLERS
#endif
#ifdef __AVR_HAVE_JMP_CALL__
#define JUMP "jmp"
#else
#define JUMP "rjmp"
#endif
__asm__(".section .vectors,\"ax\"\n" HANDLERS " clr r1\n " JUMP " start\n .text\n");
#else
__asm__(".section .vectors,\"ax\"\n la sp, STACK_TOP\n j start\n .text\n");
#endif
