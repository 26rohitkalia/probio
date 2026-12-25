/* For an RP2040, built with Raspberry Pi's own pico-sdk (see pico-sdk.txt), so that a program
 * starts, prints, and calculates as those of its users do. It talks to the same chips as buses.c
 * and prints the same about them, and
 *   P####    what a PIO program counted: pulses the PWM made on the same pin
 *   D###     a sum the DMA helped with
 *   C###     a sum the second processor made
 *   F#       a root and a sine, by the floating point functions in the ROM
 *   I#       how often a timer interrupted */
#include <math.h>
#include <stdio.h>
#include "hardware/adc.h"
#include "hardware/clocks.h"
#include "hardware/dma.h"
#include "hardware/i2c.h"
#include "hardware/pio.h"
#include "hardware/pwm.h"
#include "hardware/spi.h"
#include "pico/multicore.h"
#include "pico/stdlib.h"

enum { LIGHTS = 2, SDA = 4, SCL = 5, PWM = 15, MISO = 16, CS = 17, SCK = 18, MOSI = 19, LATCH = 20 };

/* out x, 1 side 0 [2]; jmp !x, 3 side 1 [1]; jmp 0 side 1 [4]; nop side 0 [4]: a WS2812. */
static const uint16_t lights[] = {0x6221, 0x1123, 0x1400, 0xa442};
/* wait 0 pin 0; wait 1 pin 0; jmp x--, 0: one less in X for each rising edge. */
static const uint16_t count[] = {0x2020, 0x20a0, 0x0040};

static int ticks;
static bool tick(repeating_timer_t *t) { ticks++; return true; }

static void second(void) {
  uint32_t sum = 0, n = multicore_fifo_pop_blocking();
  while (n) sum += n--;
  multicore_fifo_push_blocking(sum);
}

static uint8_t spi(uint8_t b) { uint8_t r; spi_write_read_blocking(spi0, &b, &r, 1); return r; }

int main(void) {
  static const uint8_t line[] = {0x10, 0x5A, 0xC3, 0x01}, zero = 0;
  static const uint8_t on[] = {0, 0xAF, 0xA1, 0xC8, 0xB0, 0x00, 0x10}, dots[] = {0x40, 0xFF, 0x81, 0x81, 0xFF};
  uint8_t got[3];
  repeating_timer_t timer;
  setup_default_uart();
  add_repeating_timer_us(-250, tick, NULL, &timer);
  multicore_launch_core1(second);
  multicore_fifo_push_blocking(20);

  gpio_set_function(PWM, GPIO_FUNC_PWM);
  pwm_set_wrap(pwm_gpio_to_slice_num(PWM), 1249);
  pwm_set_gpio_level(PWM, 400);
  uint at = pio_add_program(pio1, &(pio_program_t){count, 3, -1});
  pio_sm_config c = pio_get_default_sm_config();
  sm_config_set_in_pins(&c, PWM);
  sm_config_set_wrap(&c, at, at + 2);
  pio_sm_init(pio1, 0, at, &c);
  pio_sm_exec(pio1, 0, pio_encode_mov_not(pio_x, pio_null));
  pio_sm_set_enabled(pio1, 0, true);
  pwm_set_enabled(pwm_gpio_to_slice_num(PWM), true);

  at = pio_add_program(pio0, &(pio_program_t){lights, 4, 0});
  pio_gpio_init(pio0, LIGHTS);
  pio_sm_set_consecutive_pindirs(pio0, 1, LIGHTS, 1, true);
  c = pio_get_default_sm_config();
  sm_config_set_sideset(&c, 1, false, false);
  sm_config_set_sideset_pins(&c, LIGHTS);
  sm_config_set_out_shift(&c, false, true, 24);
  sm_config_set_wrap(&c, 0, 3);
  sm_config_set_clkdiv(&c, clock_get_hz(clk_sys) / (800000.0f * 10));
  pio_sm_init(pio0, 1, at, &c);
  pio_sm_set_enabled(pio0, 1, true);
  pio_sm_put_blocking(pio0, 1, 0x204060u << 8);

  i2c_init(i2c0, 400000);
  gpio_set_function(SDA, GPIO_FUNC_I2C);
  gpio_set_function(SCL, GPIO_FUNC_I2C);
  if (i2c_read_blocking(i2c0, 0x3D, got, 1, false) == PICO_ERROR_GENERIC) putchar('n');
  if (i2c_write_blocking(i2c0, 0x48, &zero, 1, true) == 1 && i2c_read_blocking(i2c0, 0x48, got, 2, false) == 2)
    printf("T%04x", got[0] << 8 | got[1]);
  if (i2c_write_blocking(i2c0, 0x50, line, 4, false) == 4) {
    while (i2c_write_blocking(i2c0, 0x50, line, 1, true) != 1) {}
    i2c_read_blocking(i2c0, 0x50, got, 3, false);
    printf("E%02x%02x%02x", got[0], got[1], got[2]);
  }
  i2c_write_blocking(i2c0, 0x3C, on, 7, false);
  i2c_write_blocking(i2c0, 0x3C, dots, 5, false);

  spi_init(spi0, 1000000);
  gpio_set_function(MISO, GPIO_FUNC_SPI);
  gpio_set_function(SCK, GPIO_FUNC_SPI);
  gpio_set_function(MOSI, GPIO_FUNC_SPI);
  gpio_init_mask(1 << CS | 1 << LATCH);
  gpio_put(CS, 1);
  gpio_set_dir_out_masked(1 << CS | 1 << LATCH);
  gpio_put(CS, 0);
  spi(1);
  uint8_t high = spi(0xD0), low = spi(0);
  gpio_put(CS, 1);
  printf("A%03x", (high & 3) << 8 | low);
  spi(0xA5);
  gpio_put(LATCH, 1);

  static uint32_t from[100], to[100];
  for (int n = 0; n < 100; n++) from[n] = n;
  int channel = dma_claim_unused_channel(true);
  dma_channel_config d = dma_channel_get_default_config(channel);
  channel_config_set_write_increment(&d, true);
  dma_channel_configure(channel, &d, to, from, 100, true);
  dma_channel_wait_for_finish_blocking(channel);
  uint32_t sum = 0;
  for (int n = 0; n < 100; n++) sum += to[n];

  adc_init();
  adc_gpio_init(26);
  float volts = adc_read() * 3.3f / 4096;
  int seen = ticks;
  busy_wait_us(1010);
  pio_sm_exec(pio1, 0, pio_encode_mov_not(pio_isr, pio_x));
  pio_sm_exec(pio1, 0, pio_encode_push(false, false));
  printf("\nV%.2f D%lu C%lu F%.4f %.6f I%d P%d.", volts, sum, multicore_fifo_pop_blocking(), sqrtf(2),
         sin(volts > 9 ? 2 : 1), ticks - seen, pio_sm_get_blocking(pio1, 0) > 100);
  for (;;) __wfi();
}
