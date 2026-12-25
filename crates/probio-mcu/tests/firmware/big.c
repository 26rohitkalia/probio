/* What an ATmega2560 and an ATmega32U4 have that an ATmega328P does not. */
#include <stdint.h>
#include <avr/io.h>
#include <avr/interrupt.h>
int main(void);
void start(void);
#define STR(x) #x
#define JMP(x) "jmp " STR(x) "\n"
#include "start_big.h"

#ifdef __AVR_ATmega2560__
#define READY UCSR0A
#define DATA UDR0
#else
#define READY UCSR1A
#define DATA UDR1
#endif
static void put(char c) { while (!(READY & 1 << 5)) {} DATA = c; }
static void say(uint16_t n) {
  char d[5]; uint8_t k = 0;
  do d[k++] = '0' + n % 10; while (n /= 10);
  while (k) put(d[--k]);
  put(' ');
}
static uint16_t measure(uint8_t mux, uint8_t high) {
  ADMUX = 1 << 6 | mux; ADCSRB = high; ADCSRA = 0xC7;
  while (ADCSRA & 1 << 6) {}
  return ADC;
}
static volatile uint8_t edges, changes, periods, heard;
ISR(INT6_vect) { edges++; }
ISR(TIMER3_COMPC_vect) { periods++; }
#ifdef __AVR_ATmega2560__
ISR(PCINT2_vect) { changes++; }
ISR(USART3_RX_vect) { heard = UDR3; }
__attribute__((section(".far"), noinline, used)) uint16_t away(uint16_t n) { return n * 3; }
__asm__(".section .far_data,\"a\"\n FAR: .byte 5, 6, 7, 8\n .text");
extern const uint8_t FAR[];
static uint8_t elpm(uint8_t n) {
  uint8_t r; RAMPZ = 2;
  __asm__("elpm %0, Z+" : "=r"(r) : "z"((uint16_t)(uintptr_t)FAR + n));
  return r;
}
/* A call through a pointer to the upper half, where a pointer alone does not reach. */
static uint16_t call_away(uint16_t n) {
  register uint16_t a __asm__("r24") = n;
  EIND = 1;
  __asm__ volatile("ldi r30, pm_lo8(away)\n ldi r31, pm_hi8(away)\n eicall" : "+r"(a) : : "r30", "r31", "r18", "r19", "r20", "r21", "r22", "r23", "r0");
  EIND = 0;
  return a;
}
#else
ISR(PCINT0_vect) { changes++; }
ISR(TIMER4_COMPD_vect) { heard++; }
#endif

int main(void) {
#ifdef __AVR_ATmega2560__
  UBRR0 = 0; UCSR0B = 1 << 3;
  say(call_away(14)); say(away(5)); say(elpm(2));
  UBRR3 = 0; UCSR3B = 1 << 7 | 1 << 4 | 1 << 3;
  PCMSK2 = 1 << 5; PCICR = 1 << 2;
  /* Timer5: 25 % on PL4. Timer4: 50 % on PH5. Timer2 and Timer0 on PH6 and PG5. */
  DDRL = 1 << 4; TCCR5A = 1 << 5 | 1 << 1; TCCR5B = 0x19; ICR5 = 999; OCR5B = 249;
  DDRH = 1 << 5 | 1 << 6; TCCR4A = 1 << 3 | 1; TCCR4B = 9; OCR4C = 127;
  TCCR2A = 0x23; TCCR2B = 1; OCR2B = 31;
  DDRG = 1 << 5; TCCR0A = 0x23; TCCR0B = 1; OCR0B = 191;
#else
  UBRR1 = 0; UCSR1B = 1 << 3;
  PLLCSR = 1 << 1; while (!(PLLCSR & 1)) {}
  PCMSK0 = 1 << 5; PCICR = 1;
  /* Timer4: 25 % on PD7 up and down, 75 % on PC7. */
  DDRD = 1 << 7; DDRC = 1 << 7;
  TC4H = 1; OCR4C = 0x8F; TC4H = 0; OCR4D = 100; TC4H = 1; OCR4A = 300 - 256;
  TCCR4A = 1 << 7 | 1 << 1; TCCR4C = 1 << 3 | 1; TCCR4D = 1; TCCR4B = 1; TIMSK4 = 1 << 7;
#endif
  /* Timer3 up to 15999: a match every millisecond. */
  TCCR3B = 0x19; TCCR3A = 1 << 1; ICR3 = 15999; OCR3C = 100; TIMSK3 = 1 << 3;
  EICRB = 3 << 4; EIMSK = 1 << 6;
  sei();
  while (periods < 40) {}
  cli();
  say(periods); say(edges); say(changes); say(heard > 9 ? heard : heard + 100);
#ifdef __AVR_ATmega2560__
  say(measure(0, 0)); say(measure(1, 1 << 3)); say(measure(30, 0));
#else
  say(measure(7, 0)); say(measure(1, 1 << 5)); say(measure(30, 0));
#endif
  put('.');
  for (;;) {}
}
