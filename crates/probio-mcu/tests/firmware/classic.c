/* What only the parts of an STM32F1 and an STM32F4 do by themselves, without the program. It prints
 *   d       after 11 letters that the DMA sends
 *   A####   two channels of the ADC, started by a timer and brought to the memory by the DMA
 *   P####   the length of a pulse on PA0, as a timer measures it, in microseconds
 *   E####   where an encoder on PB4 and PB5 is after 20 ms
 *   C########  the checksum unit's sum of a word
 *   B       if a bit with an address of its own switches a pin
 *   .       at the end
 * PA8 and PB13 drive a half bridge at 100 kHz with half a microsecond between them, and the DMA
 * gives PB6 pulses of 1 to 4 tenths of a period, over and over. Build with build.sh. */
#include <stdint.h>
#define REG(a) (*(volatile uint32_t *)(a))
#ifdef __ARM_ARCH_7M__
#define F(f1, f4) (f1)
#else
#define F(f1, f4) (f4)
#endif
enum { USART = F(0x40013800, 0x40011000), ADC = F(0x40012400, 0x40012000), TIM1 = F(0x40012C00, 0x40010000), TIM2 = 0x40000000, TIM3 = 0x40000400, TIM4 = 0x40000800, TIM5 = 0x40000C00 };
static void put(char c) { while (!(REG(USART) & 0x80)) {} REG(USART + 4) = (uint8_t)c; }
static void hex(uint32_t v, int8_t digits) { while (digits-- > 0) put("0123456789abcdef"[v >> 4 * digits & 15]); }
static volatile uint16_t samples[2];
static const uint16_t DUTIES[4] = {10, 20, 30, 40};
/* A DMA transfer: from an STM32F1's channel or an STM32F4's stream. */
static void dma(uint32_t unit, uint32_t f1, uint32_t f4, uint32_t channel, uint32_t to_part, uint32_t ring, uint32_t part, const volatile void *memory, uint32_t count, uint32_t bytes) {
  volatile uint32_t *d = &REG(F(0x40020008 + 20 * (f1 - 1), 0x40026010 + 0x400 * unit + 0x18 * f4));
  d[1] = count; d[2] = part; d[3] = (uint32_t)memory;
  d[0] = F(1 | to_part << 4 | ring << 5 | 1 << 7 | (bytes - 1) << 8 | (bytes - 1) << 10, 1 | to_part << 6 | ring << 8 | 1 << 10 | (bytes - 1) << 11 | (bytes - 1) << 13 | channel << 25);
}
static void timer(uint32_t t, uint32_t scale, uint32_t top) { REG(t + 0x28) = scale - 1; REG(t + 0x2C) = top - 1; REG(t + 0x14) = 1; REG(t + 0x10) = 0; }
int main(void) {
#ifdef __ARM_ARCH_7M__
  REG(0x40021014) = 0x55; REG(0x40021018) = 1 << 14 | 1 << 11 | 1 << 9 | 1 << 3 | 1 << 2 | 1; REG(0x4002101C) = 0xF;
  REG(0x40010004) = 2 << 24 | 2 << 10; /* no JTAG, and TIM3 on PB4 and PB5 */
  REG(0x40010800) = 0x44444004; REG(0x40010804) = 0x444444BB; REG(0x40010C00) = 0x4B443444; REG(0x40010C04) = 0x44B44444;
#else
  REG(0x40023830) = 3 | 1 << 12 | 3 << 21; REG(0x40023844) = 1 | 1 << 4 | 1 << 8; REG(0x40023840) = 0xF;
  REG(0x40020000) = 0xA80A003E; REG(0x40020020) = 1; REG(0x40020024) = 0x71;
  REG(0x40020400) = 0x08002A40; REG(0x40020420) = 0x02220000; REG(0x40020424) = 0x00100000;
#endif
  REG(USART + 8) = F(69, 139); REG(USART + 12) = 0x2008; REG(USART + 20) = 1 << 7;
  static const char text[] = "sent alone ";
  dma(1, 4, 7, 4, 1, 0, USART + 4, text, 11, 1);
  while (!(REG(F(0x40020000, 0x40026404)) & F(1 << 13, 1 << 27))) {}
  while (!(REG(USART) & 0x40)) {}
  REG(USART + 20) = 0; put('d');

  timer(TIM1, 1, F(80, 160)); REG(TIM1 + 0x34) = F(40, 80); REG(TIM1 + 0x18) = 0x68; REG(TIM1 + 0x20) = 5;
  REG(TIM1 + 0x44) = 1 << 15 | F(4, 8); REG(TIM1 + 0x14) = 1; REG(TIM1) = 0x81;

  timer(TIM4, F(8, 16), 100); REG(TIM4 + 0x34) = 10; REG(TIM4 + 0x18) = 0x68; REG(TIM4 + 0x20) = 1;
  REG(TIM4 + 0x0C) = 1 << 8; dma(0, 7, 6, 2, 1, 1, TIM4 + 0x34, DUTIES, 4, 2); REG(TIM4 + 0x14) = 1; REG(TIM4) = 0x81;

  REG(ADC + 0x2C) = 1 << 20; REG(ADC + 0x34) = 1 | 2 << 5; REG(ADC + 4) = 1 << 8;
  dma(1, 1, 0, 0, 0, 1, ADC + 0x4C, samples, 2, 2);
  /* TIM3 is busy with the encoder on both; TIM1 or TIM2 start it at the end of a period. */
#ifdef __ARM_ARCH_7M__
  REG(ADC + 8) = 1 | 1 << 8 | 1 << 20 | 2 << 17; REG(TIM1 + 0x3C) = 20; REG(TIM1 + 0x1C) = 0x68;
#else
  REG(ADC + 8) = 1 | 1 << 8 | 1 << 9 | 1 << 28 | 2 << 24; REG(TIM1 + 0x3C) = 20; REG(TIM1 + 0x1C) = 0x68;
#endif

  timer(TIM3, 1, 1000); REG(TIM3 + 0x18) = 0x101; REG(TIM3 + 8) = 3; REG(TIM3) = 1;

  /* Both edges of PA0: a rise clears the count and a fall is timed. */
  timer(TIM2, F(8, 16), 0x10000); REG(TIM2 + 0x18) = 0x201; REG(TIM2 + 0x20) = 0x31; REG(TIM2 + 8) = 0x54; REG(TIM2) = 1;
  while (!(REG(TIM2 + 0x10) & 4)) {}
  hex(0, 0); put('A'); hex(samples[0] >> 4, 2); hex(samples[1] >> 4, 2);
  put('P'); hex(REG(TIM2 + 0x38), 4);
  timer(TIM5, F(8000, 16000), 21);
  REG(TIM5) = 1; while (!(REG(TIM5 + 0x10) & 1)) {}
  put('E'); hex(REG(TIM3 + 0x24), 4);
  REG(0x40023008) = 1; REG(0x40023000) = 0x12345678;
  put('C'); hex(REG(0x40023000), 8);
  uint32_t out = F(0x40010C0C, 0x40020414), in = F(0x40010C08, 0x40020410);
#define BIT(a, n) REG(0x42000000 + ((a) - 0x40000000) * 32 + 4 * (n))
  BIT(out, 3) = 1; put(BIT(in, 3) && REG(out) == 8 ? 'B' : 'b');
  put('.');
  for (;;) {}
}
#include "start.h"
