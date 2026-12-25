/* What firmware does all day: a tick every millisecond, sleep in between, a serial port that
 * interrupts, a button, the ADC and PWM. It prints
 *   t        every 10 ticks
 *   b        when the button pulls its pin low
 *   a###     what the ADC reads, once
 *   x -> y   the letter after every one it receives
 *   #=####   after a '#': how often a second timer interrupted
 * and a few letters of its own for each chip, at the start. */
#include <stdint.h>
static volatile uint16_t ticks, others, reading;
static volatile uint8_t pressed, converted, inbox[8], arrived, read;
static void put(char c);
static void hex(uint16_t v, int8_t digits) {
  while (digits-- > 0) put("0123456789abcdef"[(uint8_t)(v >> (4 * digits)) & 15]);
}

#if defined(__AVR__)
#define REG(a) (*(volatile uint8_t *)(a))
#define ISR(n) __attribute__((signal, used)) void __vector_##n(void)
ISR(1) { pressed = 1; }                                      /* INT0 */
ISR(9) { others++; }                                         /* TIMER2_OVF */
ISR(11) { ticks++; }                                         /* TIMER1_COMPA */
ISR(18) { inbox[arrived++ & 7] = REG(0xC6); }                            /* USART_RX */
ISR(21) { reading = REG(0x78); reading |= REG(0x79) << 8; converted = 1; } /* ADC */
static volatile char queue[16];
static volatile uint8_t in, out;
ISR(19) { /* USART_UDRE, as Arduino's Serial */
  if (in == out) REG(0xC1) &= ~0x20;
  else REG(0xC6) = queue[out++ & 15];
}
static void put(char c) {
  while ((uint8_t)(in - out) == 16) {}
  queue[in & 15] = c;
  in++;
  REG(0xC1) |= 0x20;
}
static void setup(void) {
  REG(0xC0) = 0x02; REG(0xC5) = 0; REG(0xC4) = 16; REG(0xC1) = 0x98; /* 115200 */
  REG(0x80) = 0; REG(0x89) = 249 >> 8; REG(0x88) = 249; REG(0x6F) = 2; REG(0x81) = 0x0B; /* 1 ms */
  REG(0x24) = 0x08; REG(0xB3) = 64; REG(0xB0) = 0x81; REG(0xB1) = 4; REG(0x70) = 1; /* PWM on 11 */
  REG(0x2A) = 0x40; REG(0x47) = 192; REG(0x44) = 0x83; REG(0x45) = 3; /* PWM on 6 */
  REG(0x2B) = 0x04; REG(0x69) = 0x02; REG(0x3D) = 1; /* button on 2 with a pull-up */
  REG(0x7C) = 0x40; REG(0x7A) = 0xCF;
  __asm__("sei");
}
static void sleep(void) { REG(0x53) = 1; __asm__("sleep"); }
static void special(void) {
  /* An SBI on a PIN register switches one pin over and leaves the others. */
  REG(0x24) |= 0x03; REG(0x25) |= 0x02;
  __asm__("sbi 3, 0");
  put((REG(0x25) & 3) == 3 ? 'P' : 'p');
}
#define J(n) " jmp __vector_" #n "\n"
#define B " jmp bad\n"
#define HANDLERS " jmp go\n" J(1) B B B B B B B J(9) B J(11) B B B B B B J(18) J(19) B J(21) B B B B "go:\n"
__attribute__((used)) void bad(void) { for (;;) {} }

#elif defined(__arm__)
#define REG(a) (*(volatile uint32_t *)(a))
#ifdef __ARM_ARCH_6M__
static void put(char c) {
  while (!(REG(0x4001381C) & 0x80)) {}
  REG(0x40013828) = (uint8_t)c;
}
#else /* an STM32F1 or an STM32F4 */
#ifdef __ARM_ARCH_7M__
#define USART 0x40013800
#define ADC 0x40012400
#define EXTI 0x40010400
#else
#define USART 0x40011000
#define ADC 0x40012000
#define EXTI 0x40013C00
#endif
static void put(char c) {
  while (!(REG(USART) & 0x80)) {}
  REG(USART + 4) = (uint8_t)c;
}
#endif
static volatile uint32_t other_task;
uint32_t *volatile task_stack;
static uint32_t stack_b[64];
void SysTick(void) { ticks++; REG(0xE000ED04) = 1u << 28; }
/* Two tasks take turns, as in any RTOS. */
__attribute__((naked)) void PendSV(void) {
  __asm__(" mrs r0, psp\n sub r0, #32\n mov r3, r0\n stmia r3!, {r4-r7}\n mov r4, r8\n mov r5, r9\n mov r6, r10\n mov r7, r11\n"
          " stmia r3!, {r4-r7}\n ldr r1, =task_stack\n ldr r2, [r1]\n str r0, [r1]\n add r2, #16\n ldmia r2!, {r4-r7}\n"
          " mov r8, r4\n mov r9, r5\n mov r10, r6\n mov r11, r7\n msr psp, r2\n sub r2, #32\n ldmia r2!, {r4-r7}\n bx lr\n .ltorg\n");
}
static void task_b(void) { for (;;) other_task++; }
__attribute__((naked)) void SVCall(void) { /* gives back twice what it was given */
  __asm__(" mrs r0, psp\n ldr r1, [r0]\n add r1, r1\n str r1, [r0]\n bx lr\n");
}
#ifndef __ARM_ARCH_6M__
void Exti0(void) { REG(EXTI + 0x14) = 1; pressed = 1; }
void Adc(void) { reading = REG(ADC + 0x4C); converted = 1; }
void Tim4(void) { REG(0x40000810) = 0; others++; }
void Usart1(void) { if (REG(USART) & 0x20) inbox[arrived++ & 7] = REG(USART + 4); }
static void setup(void) {
#ifdef __ARM_ARCH_7M__
  /* 72 MHz from a crystal of 8, and half of that for the slower bus. */
  REG(0x40021000) |= 1 << 16; while (!(REG(0x40021000) & 1 << 17)) {}
  REG(0x40022000) = 0x12;
  REG(0x40021004) = 7 << 18 | 1 << 16 | 2 << 14 | 4 << 8;
  REG(0x40021000) |= 1 << 24; while (!(REG(0x40021000) & 1 << 25)) {}
  REG(0x40021004) |= 2; while ((REG(0x40021004) & 0xC) != 8) {}
  REG(0x40021018) = 1 << 14 | 1 << 9 | 1 << 3 | 1 << 2 | 1; REG(0x4002101C) = 6;
  REG(0x40010800) = 0x4B444408; REG(0x40010804) = 0x444444B4; REG(0x4001080C) = 1; /* PA0 with a pull-up, PA1 analog, PA6 PA9 with a function */
  REG(USART + 8) = 625; /* 115200 */
#define MHZ 72
#else
  /* 168 MHz from a crystal of 8, and a quarter and half of that for the buses. */
  REG(0x40023800) |= 1 << 16; while (!(REG(0x40023800) & 1 << 17)) {}
  REG(0x40023C00) = 0x705;
  REG(0x40023804) = 1 << 22 | 7 << 24 | 336 << 6 | 8;
  REG(0x40023808) = 4 << 13 | 5 << 10;
  REG(0x40023800) |= 1 << 24; while (!(REG(0x40023800) & 1 << 25)) {}
  REG(0x40023808) |= 2; while ((REG(0x40023808) & 0xC) != 8) {}
  REG(0x40023830) = 3; REG(0x40023844) = 1 << 4 | 1 << 8 | 1 << 14; REG(0x40023840) = 6;
  REG(0x40020000) = 0xA828200C; REG(0x4002000C) = 1; REG(0x40020020) = 2 << 24; REG(0x40020024) = 0x770;
  REG(USART + 8) = 729; /* 115200 */
#define MHZ 84
#endif
  REG(USART + 12) = 0x202C;
  REG(0x40000428) = MHZ - 1; REG(0x4000042C) = 999; REG(0x40000434) = 250; /* TIM3: 1 kHz, a quarter */
  REG(0x40000418) = 0x68; REG(0x40000420) = 1; REG(0x40000414) = 1; REG(0x40000400) = 0x81;
  REG(0x40000828) = MHZ - 1; REG(0x4000082C) = 499; REG(0x40000814) = 1; REG(0x40000810) = 0; /* TIM4: 2 kHz */
  REG(0x4000080C) = 1; REG(0x40000800) = 1;
  REG(EXTI + 12) = 1; REG(EXTI) = 1;
  REG(ADC + 0x10) = 7 << 3; REG(ADC + 0x34) = 1; REG(ADC + 4) = 1 << 5;
#ifdef __ARM_ARCH_7M__
  REG(ADC + 8) = 1; REG(ADC + 8) = 5; while (REG(ADC + 8) & 4) {}
  REG(ADC + 8) = 1 | 1 << 20 | 7 << 17; REG(ADC + 8) |= 1 << 22;
#else
  REG(ADC + 0x304) = 1 << 16; REG(ADC + 8) = 1; REG(ADC + 8) |= 1 << 30;
#endif
  REG(0xE000E100) = 1u << 6 | 1u << 18 | 1u << 30; REG(0xE000E104) = 1 << 5;
  *(volatile uint8_t *)0xE000ED22 = 0xF0; /* PendSV after all others */
  REG(0xE000E014) = (MHZ == 72 ? 72000 : 168000) - 1; REG(0xE000E018) = 0; REG(0xE000E010) = 7;
}
#define PORT_B(r) REG((MHZ == 72 ? 0x40010C00 : 0x40020400) + (r))
#else
void Exti0(void) { REG(0x40010414) = 1; pressed = 1; }
void Adc(void) { reading = REG(0x40012440); converted = 1; }
void Tim14(void) { REG(0x40002010) = 0; others++; }
void Usart1(void) { if (REG(0x4001381C) & 0x20) inbox[arrived++ & 7] = REG(0x40013824); }
static void setup(void) {
  /* 48 MHz from the PLL, waiting for each step as ST's code does. */
  REG(0x40021000) |= 1; while (!(REG(0x40021000) & 2)) {}
  REG(0x40022000) = 0x11;
  REG(0x40021004) = 10u << 18;
  REG(0x40021000) |= 1u << 24; while (!(REG(0x40021000) & 1u << 25)) {}
  REG(0x40021004) |= 2; while ((REG(0x40021004) & 0xC) != 8) {}
  REG(0x40021014) |= 0x00020000; REG(0x40021018) |= 0x5201; REG(0x4002101C) |= 0x102;
  REG(0x48000000) = 0x2828200C; /* PA1 analog, PA6 PA9 PA10 with a function, PA0 input */
  REG(0x4800000C) = 1;
  REG(0x48000020) = 1u << 24; REG(0x48000024) = 0x110;
  REG(0x4001380C) = 417; REG(0x40013800) = 0x2D; /* 115200 */
  while (!(REG(0x4001381C) & 1u << 21)) {}
  REG(0x40000428) = 47; REG(0x4000042C) = 999; REG(0x40000434) = 250; /* TIM3: 1 kHz, a quarter */
  REG(0x40000418) = 0x68; REG(0x40000420) = 1; REG(0x40000414) = 1; REG(0x40000400) = 0x81;
  REG(0x40002028) = 47; REG(0x4000202C) = 499; REG(0x4000200C) = 1; REG(0x40002000) = 1; /* TIM14: 2 kHz */
  REG(0x40010008) = 0; REG(0x4001040C) = 1; REG(0x40010400) = 1;
  REG(0x40012408) = 1u << 31; while (REG(0x40012408) & 1u << 31) {}
  REG(0x40012408) = 1; while (!(REG(0x40012400) & 1)) {}
  REG(0x40012414) = 7; REG(0x40012428) = 2; REG(0x40012404) = 4; REG(0x40012408) |= 4;
  REG(0xE000E100) = 1u << 5 | 1u << 12 | 1u << 19 | 1u << 27;
  REG(0xE000ED20) = 0x00C00000; /* PendSV after all others */
  REG(0xE000E014) = 47999; REG(0xE000E018) = 0; REG(0xE000E010) = 7;
}
#endif
static void special(void) {
  static uint32_t stack_a[256];
  /* Part of a register: BRR through the upper half of BSRR. */
#ifdef __ARM_ARCH_6M__
  REG(0x48000400) = 0x5; REG(0x48000414) = 3; *(volatile uint16_t *)0x4800041A = 1;
  put(REG(0x48000414) == 2 ? 'H' : 'h');
#else
  enum { OUT = MHZ == 72 ? 12 : 0x14, SET = MHZ == 72 ? 16 : 0x18 };
  PORT_B(0) = MHZ == 72 ? 0x44444433 : 0x285; PORT_B(OUT) = 3; *(volatile uint16_t *)&PORT_B(SET + 2) = 1;
  put(PORT_B(OUT) == 2 ? 'H' : 'h');
#endif
  stack_b[63] = 1u << 24; stack_b[62] = (uint32_t)task_b;
  __asm__("cpsid i");
  task_stack = &stack_b[48];
  /* This task keeps the stack it has. Interrupts get another one. */
  __asm__(" mov r0, sp\n msr psp, r0\n movs r0, #2\n msr control, r0\n isb\n msr msp, %0\n cpsie i\n"
          : : "r"(stack_a + 256) : "r0");
}
static uint32_t doubled(uint32_t v) {
  register uint32_t r0 __asm__("r0") = v;
  __asm__("svc 0" : "+r"(r0) : : "r1");
  return r0;
}
static void sleep(void) { __asm__("wfi"); }
#ifdef __ARM_ARCH_6M__
#define HANDLERS [11] = SVCall, [14] = PendSV, [15] = SysTick, [21] = Exti0, [28] = Adc, [35] = Tim14, [43] = Usart1
#else
#define HANDLERS [11] = SVCall, [14] = PendSV, [15] = SysTick, [22] = Exti0, [34] = Adc, [46] = Tim4, [53] = Usart1
#endif

#else
#define REG(a) (*(volatile uint32_t *)(a))
static void put(char c) {
  while (!(REG(0x40003008) & 1)) {}
  REG(0x4000300C) = (uint8_t)c;
}
#define TIME (*(volatile uint64_t *)0x0200BFF8)
#define COMPARE (*(volatile uint64_t *)0x02004000)
__attribute__((interrupt("machine"), aligned(4))) static void timer(void) {
  COMPARE += 16000;
  ticks++;
  if (!(REG(0x40000008) & 2) && !pressed) pressed = 1;
  if (REG(0x40002000) & 2) { reading = REG(0x40002008); converted = 1; }
}
__attribute__((interrupt("machine"), aligned(4))) static void software(void) { REG(0x02000000) = 0; others++; }
static volatile uint32_t causes;
__attribute__((interrupt("machine"), aligned(4))) static void exception(void) {
  uint32_t cause, at;
  __asm__("csrr %0, mcause\n csrr %1, mepc" : "=r"(cause), "=r"(at));
  causes = causes << 4 | cause;
  __asm__("csrw mepc, %0" : : "r"(at + 4));
}
__attribute__((naked, aligned(64), used)) static void vectors(void) {
  __asm__(".option push\n.option norvc\n j %0\n nop\n nop\n j %1\n nop\n nop\n nop\n j %2\n.option pop" : : "i"(exception), "i"(software), "i"(timer));
}
static void setup(void) {
  REG(0x40003004) = 139; REG(0x40003000) = 1;
  REG(0x40001008) = 999; REG(0x40001010) = 250; REG(0x40001000) = 3; REG(0x40000000) = 1 << 6;
  REG(0x4000000C) = 2;
  REG(0x40002004) = 0; REG(0x40002000) = 1;
  __asm__("csrw mtvec, %0" : : "r"((uint32_t)vectors | 1));
  COMPARE = TIME + 16000;
  __asm__("csrw mie, %0\n csrsi mstatus, 8" : : "r"(0x88));
}
static void special(void) {
  __asm__("ecall\n .word 0xFFFFFFFF");
  put(causes == 0xB2 ? 'E' : 'e');
}
static void sleep(void) {
  if (REG(0x40003008) & 2) inbox[arrived++ & 7] = REG(0x40003010);
  else __asm__("wfi");
}
#endif

int main(void) {
  uint16_t next = 10;
  setup();
  special();
#ifdef __arm__
  put(doubled(21) == 42 ? 'S' : 's');
#endif
  for (;;) {
    sleep();
#ifdef __riscv
    if (ticks == next) REG(0x02000000) = 1;
#endif
    if ((int16_t)(ticks - next) >= 0) { next += 10; put('t'); }
    if (pressed == 1) { pressed = 2; put('b'); }
    if (converted == 1) { converted = 2; put('a'); hex(reading, 3); }
    if (arrived != read) {
      char c = inbox[read++ & 7];
      if (c == '#') {
        put('='); hex(others, 4);
#ifdef __arm__
        put(other_task > 1000 ? 'B' : '!');
#endif
      } else put(c + 1);
    }
  }
}
#include "start.h"
