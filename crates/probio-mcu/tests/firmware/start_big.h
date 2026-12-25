/* Which of its interrupts big.c uses, by the numbers in the datasheets. */
#define NO " jmp 0\n"
#define NO2 NO NO
#define NO4 NO2 NO2
#define TO(n) " jmp __vector_" #n "\n"
#ifdef __AVR_ATmega2560__
/* INT6 7, PCINT2 11, TIMER3_COMPC 34, USART3_RX 54 */
#define HANDLERS " jmp start\n" NO4 NO2 TO(7) NO2 NO TO(11) NO4 NO4 NO4 NO4 NO4 NO2 TO(34) NO4 NO4 NO4 NO4 NO2 NO TO(54) NO2
#else
/* INT6 7, PCINT0 9, TIMER3_COMPC 34, TIMER4_COMPD 40 */
#define HANDLERS " jmp start\n" NO4 NO2 TO(7) NO TO(9) NO4 NO4 NO4 NO4 NO4 NO4 TO(34) NO4 NO TO(40) NO2
#endif
#include "start.h"
