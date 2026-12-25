//! The serial ports every kind of chip has, bit by bit as they are on the wires.
//!
//! The registers in front of them differ, and stay with each chip. Times are in clock cycles.

#![allow(clippy::cast_possible_truncation)]

use std::collections::VecDeque;

/// What a chip has sent. Only the end of a long log is kept.
#[derive(Debug, Clone, Default)]
pub(crate) struct Log(Vec<u8>);

impl Log {
    const MOST: usize = 16 * 1024;

    pub fn push(&mut self, byte: u8) {
        if self.0.len() >= Self::MOST {
            self.0.drain(..Self::MOST / 2);
        }
        self.0.push(byte);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0)
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
            .collect()
    }
}

/// A UART: a start bit, eight bits from the lowest up, a stop bit.
#[derive(Debug, Clone)]
pub(crate) struct Uart {
    /// The bits still to send, the current one lowest.
    frame: u16,
    bits_left: u8,
    left: u32,
    /// Bytes written while one was being sent. A chip holds one; more are forgiven.
    waiting: VecDeque<u8>,
    /// A byte that arrived and that the program has not read.
    received: Option<u8>,
    /// Until the byte that was typed in has arrived.
    typed_left: u32,
    /// The wire has been high, so that a falling edge is a start bit and not a missing pull-up.
    idle: bool,
    listening_bits: u8,
    listening_left: u32,
    heard: u8,
}

impl Default for Uart {
    fn default() -> Self {
        Self {
            frame: 1,
            bits_left: 0,
            left: 0,
            waiting: VecDeque::new(),
            received: None,
            typed_left: 0,
            idle: false,
            listening_bits: 0,
            listening_left: 0,
            heard: 0,
        }
    }
}

impl Uart {
    pub fn send(&mut self, byte: u8, bit: u32) {
        if self.bits_left == 0 {
            self.begin(byte);
            self.left = bit;
        } else if self.waiting.len() < 256 {
            self.waiting.push_back(byte);
        }
    }

    fn begin(&mut self, byte: u8) {
        self.frame = u16::from(byte) << 1 | 1 << 9;
        self.bits_left = 10;
    }

    /// Bytes that wait behind the one on the wire.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// The program can write the next byte.
    pub fn has_room(&self) -> bool {
        self.waiting.is_empty()
    }

    pub const fn is_sending(&self) -> bool {
        self.bits_left > 0
    }

    pub const fn line(&self) -> bool {
        self.bits_left == 0 || self.frame & 1 != 0
    }

    pub const fn has_received(&self) -> bool {
        self.received.is_some()
    }

    /// The last byte that arrived.
    pub fn take(&mut self) -> Option<u8> {
        self.received.take()
    }

    /// Nothing to do in `tick` unless a byte is on its way in or out.
    pub fn is_quiet(&self, typed: &VecDeque<u8>, wire: Option<bool>) -> bool {
        self.bits_left == 0
            && self.listening_bits == 0
            && typed.is_empty()
            && (wire == Some(true)) == self.idle
    }

    /// For so many cycles nothing happens but that time passes.
    pub fn quiet_for(&self, typed: &VecDeque<u8>, listening: bool, wire: Option<bool>) -> u32 {
        let mut soon = 1 << 24;
        if self.bits_left > 0 {
            soon = self.left;
        }
        if !listening {
            return soon.max(1);
        }
        if self.listening_bits > 0 {
            soon = soon.min(self.listening_left);
        } else if (wire == Some(true)) != self.idle {
            soon = 1;
        } else if self.received.is_none() && !typed.is_empty() {
            soon = soon.min(self.typed_left);
        }
        soon.max(1)
    }

    /// `typed` is what the user sends to the chip, `wire` the level of its receiving pin.
    pub fn tick(
        &mut self,
        cycles: u32,
        bit: u32,
        listening: bool,
        typed: &mut VecDeque<u8>,
        wire: Option<bool>,
    ) {
        let bit = bit.max(1);
        let mut past = cycles;
        while self.bits_left > 0 {
            if past < self.left {
                self.left -= past;
                break;
            }
            past -= self.left;
            self.left = bit;
            self.frame >>= 1;
            self.bits_left -= 1;
            if self.bits_left == 0 {
                if let Some(next) = self.waiting.pop_front() {
                    self.begin(next);
                }
            }
        }
        if !listening {
            self.typed_left = 0;
            self.listening_bits = 0;
            self.idle = false;
            return;
        }
        if self.listening_bits > 0 {
            self.hear(cycles, bit, wire.unwrap_or(true));
        } else if wire == Some(false) && self.idle {
            self.idle = false;
            self.listening_bits = 9;
            // The middle of the first bit after the start bit.
            self.listening_left = bit + bit / 2;
        } else {
            self.idle = wire == Some(true);
            if self.received.is_none() && !typed.is_empty() {
                if self.typed_left == 0 {
                    self.typed_left = bit * 10;
                } else if cycles >= self.typed_left {
                    self.typed_left = 0;
                    self.received = typed.pop_front();
                } else {
                    self.typed_left -= cycles;
                }
            }
        }
    }

    fn hear(&mut self, cycles: u32, bit: u32, high: bool) {
        if cycles < self.listening_left {
            self.listening_left -= cycles;
            return;
        }
        self.listening_left = (self.listening_left + bit).saturating_sub(cycles);
        self.listening_bits -= 1;
        if self.listening_bits > 0 {
            self.heard = self.heard >> 1 | u8::from(high) << 7;
        } else if high {
            // With a stop bit it was a byte. One the program has not read yet is lost.
            self.received = Some(self.heard);
            self.idle = true;
        }
    }
}

/// The controlling side of SPI, one byte at a time, or a longer word.
#[derive(Debug, Clone, Default)]
pub(crate) struct Spi {
    /// Half clock periods left, two for each bit. An even number: the clock is at rest.
    halves: u8,
    /// How many there are in all.
    all: u8,
    left: u32,
    half: u32,
    /// The bits to send, the next one highest.
    out: u16,
    input: u16,
    late: bool,
}

impl Spi {
    /// `late` is `CPHA`: a bit is put out on the first edge of the clock and read on the second.
    pub fn send(&mut self, byte: u8, half: u32, late: bool) {
        self.send_word(byte.into(), 8, half, late);
    }

    pub fn send_word(&mut self, word: u16, bits: u8, half: u32, late: bool) {
        self.all = 2 * bits.clamp(1, 16);
        self.halves = self.all;
        self.half = half.max(1);
        // The cycle in which it is started doesn't count, or the first bit and the clock would
        // change together.
        self.left = self.half + 1;
        self.out = word << (16 - self.all / 2);
        self.input = 0;
        self.late = late;
    }

    pub const fn is_busy(&self) -> bool {
        self.halves > 0
    }

    /// The clock is away from the level it rests at.
    pub const fn clock(&self) -> bool {
        self.halves % 2 == 1
    }

    pub const fn data(&self) -> bool {
        self.out >> 15 != 0
    }

    /// The byte that came in, once it is complete.
    pub fn tick(&mut self, cycles: u32, input: bool) -> Option<u8> {
        self.tick_word(cycles, input).map(|word| word as u8)
    }

    pub fn tick_word(&mut self, cycles: u32, input: bool) -> Option<u16> {
        let mut past = cycles;
        while self.halves > 0 {
            if past < self.left {
                self.left -= past;
                return None;
            }
            past -= self.left;
            self.left = self.half;
            self.halves -= 1;
            let first_edge = self.halves % 2 == 1;
            if first_edge != self.late {
                self.input = self.input << 1 | u16::from(input);
            } else if (self.late && self.halves < self.all - 1) || (!self.late && self.halves > 0) {
                self.out <<= 1;
            }
            if self.halves == 0 {
                return Some(self.input);
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum I2cPhase {
    /// Between transfers. While the bus is taken, the clock is held low.
    #[default]
    Rest,
    Start,
    Byte,
    Stop,
}

/// The controlling side of I²C.
#[derive(Debug, Clone, Default)]
pub(crate) struct I2c {
    phase: I2cPhase,
    /// Quarters of a clock period done in this phase.
    quarter: u8,
    left: u32,
    period: u32,
    shift: u8,
    reading: bool,
    more: bool,
    /// Something on the bus pulled the data low in the ninth bit of the last byte.
    pub acknowledged: bool,
    pub data_low: bool,
    pub clock_low: bool,
}

impl I2c {
    fn begin(&mut self, phase: I2cPhase, period: u32) {
        self.phase = phase;
        self.quarter = 0;
        self.period = (period / 4).max(1);
        self.left = self.period;
    }

    pub fn start(&mut self, period: u32) {
        self.data_low = false;
        self.begin(I2cPhase::Start, period);
    }

    pub fn stop(&mut self, period: u32) {
        self.data_low = true;
        self.begin(I2cPhase::Stop, period);
    }

    pub fn write(&mut self, byte: u8, period: u32) {
        self.begin(I2cPhase::Byte, period);
        self.shift = byte;
        self.reading = false;
        self.data_low = byte & 0x80 == 0;
    }

    /// `more` asks for another byte after this one.
    pub fn read(&mut self, more: bool, period: u32) {
        self.begin(I2cPhase::Byte, period);
        self.shift = 0;
        self.reading = true;
        self.more = more;
        self.data_low = false;
    }

    /// Whether the byte that comes in is answered. That may change until its last bit.
    pub fn answer(&mut self, more: bool) {
        self.more = more;
    }

    /// Cycles until something changes on the wires.
    pub const fn left(&self) -> u32 {
        self.left
    }

    pub fn is_busy(&self) -> bool {
        self.phase != I2cPhase::Rest
    }

    /// The byte that was on the wire, once the phase is over.
    pub fn tick(&mut self, cycles: u32, wire: bool) -> Option<u8> {
        let mut past = cycles;
        while self.phase != I2cPhase::Rest {
            if past < self.left {
                self.left -= past;
                return None;
            }
            past -= self.left;
            self.left = self.period;
            self.quarter += 1;
            if self.step(wire) {
                self.phase = I2cPhase::Rest;
                return Some(self.shift);
            }
        }
        None
    }

    fn step(&mut self, wire: bool) -> bool {
        match (self.phase, self.quarter) {
            (I2cPhase::Start, 1) | (I2cPhase::Stop, 2) => self.clock_low = false,
            (I2cPhase::Start, 2) => self.data_low = true,
            // The data only moves on some time after the clock fell, or it would be a stop.
            (I2cPhase::Start, 3) => self.clock_low = true,
            (I2cPhase::Stop, 3) => self.data_low = false,
            (I2cPhase::Start | I2cPhase::Stop, 4) => return true,
            (I2cPhase::Byte, q) => match q % 4 {
                1 => self.clock_low = false,
                2 if self.reading && q < 32 => self.shift = self.shift << 1 | u8::from(wire),
                2 if q == 34 => self.acknowledged = !wire,
                3 => self.clock_low = true,
                0 if q == 36 => {
                    self.data_low = false;
                    return true;
                }
                // The ninth bit: whoever listens pulls low to say that it got the byte.
                0 if q == 32 => self.data_low = self.reading && self.more,
                0 if !self.reading => self.data_low = self.shift << (q / 4) & 0x80 == 0,
                _ => {}
            },
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_uart_hears_what_another_sends() {
        let (mut from, mut to) = (Uart::default(), Uart::default());
        let mut heard = Vec::new();
        let none = &mut VecDeque::new();
        to.tick(3, 136, true, none, Some(from.line()));
        for b in *b"A\x00\xFFz" {
            from.send(b, 139);
        }
        for _ in 0..3000 {
            from.tick(3, 139, false, none, None);
            // A clock that is off by 2 % still works.
            to.tick(3, 136, true, none, Some(from.line()));
            heard.extend(to.take());
        }
        assert_eq!(heard, b"A\x00\xFFz");
    }

    #[test]
    fn a_wire_that_was_never_high_is_no_byte() {
        let mut uart = Uart::default();
        for _ in 0..3000 {
            uart.tick(3, 16, true, &mut VecDeque::new(), Some(false));
        }
        assert!(!uart.has_received());
    }

    #[test]
    fn spi_in_a_loop_returns_what_it_sent_in_both_phases() {
        for late in [false, true] {
            for byte in [0xA5, 0x01, 0x80, 0xFF] {
                let mut spi = Spi::default();
                spi.send(byte, 4, late);
                let (mut edges, mut before, mut got) = (0, false, None);
                for _ in 0..200 {
                    let level = spi.data();
                    got = got.or(spi.tick(1, level));
                    edges += u32::from(spi.clock() != before);
                    before = spi.clock();
                }
                assert_eq!((got, edges), (Some(byte), 16), "{byte:x} {late}");
            }
        }
    }

    #[test]
    fn i2c_puts_a_start_nine_clocks_and_a_stop_on_the_wires() {
        let mut bus = I2c::default();
        let mut seen = String::new();
        let mut bits = Vec::new();
        for phase in 0..3 {
            match phase {
                0 => bus.start(40),
                1 => bus.write(0xA6, 40),
                _ => bus.stop(40),
            }
            loop {
                let before = (bus.clock_low, bus.data_low);
                let done = bus.tick(1, true).is_some();
                if !before.0 && !bus.clock_low && before.1 != bus.data_low {
                    seen.push(if bus.data_low { 'S' } else { 'P' });
                }
                if before.0 && !bus.clock_low {
                    bits.push(u8::from(!bus.data_low));
                }
                if done {
                    break;
                }
            }
        }
        assert_eq!(seen, "SP");
        // The byte, the bit for an answer, and the clock going up for the stop.
        assert_eq!(bits, [1, 0, 1, 0, 0, 1, 1, 0, 1, 0]);
        assert!(!bus.acknowledged);
        assert!(!bus.clock_low && !bus.data_low);
    }
}
