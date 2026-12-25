//! What differs between the AVRs: which ports, timers and serial ports they have, on which pins, and
//! where a program is interrupted. Most registers are at the same address in all of them.

use crate::avr::McuVariant;

/// A port, by its place in [`PORTS`], and a pin of it.
pub(crate) type Pin = (usize, usize);

/// The letters of the ports, the three of an ATmega328P first, and where their registers start.
pub(crate) const LETTERS: &[u8; 11] = b"BCDEFGAHJKL";
pub(crate) const PORTS: [usize; 11] = [
    0x23, 0x26, 0x29, 0x2C, 0x2F, 0x32, 0x20, 0x100, 0x103, 0x106, 0x109,
];
pub(crate) const B: usize = 0;
pub(crate) const C: usize = 1;
pub(crate) const D: usize = 2;
pub(crate) const E: usize = 3;
pub(crate) const F: usize = 4;
const G: usize = 5;
const A: usize = 6;
const H: usize = 7;
const J: usize = 8;
pub(crate) const K: usize = 9;
const L: usize = 10;

pub(crate) const TIFR: [usize; 6] = [0x35, 0x36, 0x37, 0x38, 0x39, 0x3A];
const TIMSK: [usize; 6] = [0x6E, 0x6F, 0x70, 0x71, 0x72, 0x73];
pub(crate) const PCIFR: usize = 0x3B;
pub(crate) const EIFR: usize = 0x3C;
pub(crate) const EIMSK: usize = 0x3D;
pub(crate) const PCICR: usize = 0x68;

/// One that a program can be interrupted for: a flag, what allows it, and where the program goes on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Interrupt {
    pub flags: usize,
    pub bit: u8,
    pub mask: usize,
    pub mask_bit: u8,
    pub vector: usize,
    /// Going there clears the flag.
    pub clears: bool,
}

const fn on(flags: usize, bit: u8, mask: usize, mask_bit: u8, vector: usize) -> Interrupt {
    Interrupt {
        flags,
        bit,
        mask,
        mask_bit,
        vector,
        clears: true,
    }
}
const fn stays(from: Interrupt) -> Interrupt {
    Interrupt {
        clears: false,
        ..from
    }
}
const fn external(k: u8, vector: usize) -> Interrupt {
    on(EIFR, k, EIMSK, k, vector)
}
const fn pins(group: u8, vector: usize) -> Interrupt {
    on(PCIFR, group, PCICR, group, vector)
}
/// Bit 0 is an overflow, 1 to 3 the matches and 5 a capture.
const fn timer(n: usize, bit: u8, vector: usize) -> Interrupt {
    on(TIFR[n], bit, TIMSK[n], bit, vector)
}
/// Bit 7 is a byte that came, 5 room for one and 6 the end of the last one.
const fn serial(base: usize, bit: u8, vector: usize) -> Interrupt {
    let it = on(base, bit, base + 1, bit, vector);
    if bit == 6 {
        it
    } else {
        stays(it)
    }
}
const fn spi(vector: usize) -> Interrupt {
    on(0x4D, 7, 0x4C, 7, vector)
}
const fn adc(vector: usize) -> Interrupt {
    on(0x7A, 4, 0x7A, 3, vector)
}
const fn i2c(vector: usize) -> Interrupt {
    stays(on(0xBC, 7, 0xBC, 0, vector))
}

/// A serial port: where its registers start, and its pins.
#[derive(Debug)]
pub(crate) struct SerialPort {
    pub base: usize,
    pub rx: Pin,
    pub tx: Pin,
}

/// Pins whose changes a group of [`PCIFR`] tells of: the port, which of its pins, the group, and by
/// how much their bits are moved in its mask.
pub(crate) type ChangeGroup = (usize, u8, u8, u8);

#[derive(Debug)]
pub(crate) struct Chip {
    /// A bit for each port of [`PORTS`] it has.
    pub ports: u16,
    /// Addresses from here on are memory and nothing else.
    pub ram_start: usize,
    pub timers: &'static [usize],
    /// Pins that a timer can take over, the timer, and which of its compare values.
    pub outputs: &'static [(Pin, usize, usize)],
    pub external: [Option<Pin>; 8],
    pub changes: &'static [ChangeGroup],
    pub serial: &'static [SerialPort],
    /// Clock, data out and data in.
    pub spi: [Pin; 3],
    /// Clock and data.
    pub i2c: [Pin; 2],
    /// How many bytes an address of the program takes on the stack.
    pub return_bytes: u32,
    /// The first one goes first.
    pub interrupts: &'static [Interrupt],
}

const NONE: Pin = (usize::MAX, 0);

static TINY85: Chip = Chip {
    ports: 1,
    ram_start: 0x100,
    timers: &[0],
    outputs: &[((B, 0), 0, 0), ((B, 1), 0, 1)],
    external: [Some((B, 2)), None, None, None, None, None, None, None],
    changes: &[(B, 0xFF, 0, 0)],
    serial: &[],
    spi: [NONE; 3],
    i2c: [NONE; 2],
    return_bytes: 2,
    interrupts: &[
        external(0, 1),
        pins(0, 2),
        timer(0, 0, 5),
        adc(8),
        timer(0, 1, 10),
        timer(0, 2, 11),
    ],
};

static MEGA328: Chip = Chip {
    ports: 0b111,
    ram_start: 0x100,
    timers: &[0, 1, 2],
    outputs: &[
        ((D, 6), 0, 0),
        ((D, 5), 0, 1),
        ((B, 1), 1, 0),
        ((B, 2), 1, 1),
        ((B, 3), 2, 0),
        ((D, 3), 2, 1),
    ],
    external: [
        Some((D, 2)),
        Some((D, 3)),
        None,
        None,
        None,
        None,
        None,
        None,
    ],
    changes: &[(B, 0xFF, 0, 0), (C, 0xFF, 1, 0), (D, 0xFF, 2, 0)],
    serial: &[SerialPort {
        base: 0xC0,
        rx: (D, 0),
        tx: (D, 1),
    }],
    spi: [(B, 5), (B, 3), (B, 4)],
    i2c: [(C, 5), (C, 4)],
    return_bytes: 2,
    interrupts: &[
        external(0, 0x02),
        external(1, 0x04),
        pins(0, 0x06),
        pins(1, 0x08),
        pins(2, 0x0A),
        timer(2, 1, 0x0E),
        timer(2, 2, 0x10),
        timer(2, 0, 0x12),
        timer(1, 5, 0x14),
        timer(1, 1, 0x16),
        timer(1, 2, 0x18),
        timer(1, 0, 0x1A),
        timer(0, 1, 0x1C),
        timer(0, 2, 0x1E),
        timer(0, 0, 0x20),
        spi(0x22),
        serial(0xC0, 7, 0x24),
        serial(0xC0, 5, 0x26),
        serial(0xC0, 6, 0x28),
        adc(0x2A),
        i2c(0x30),
    ],
};

static MEGA2560: Chip = Chip {
    ports: 0x7FF,
    ram_start: 0x200,
    timers: &[0, 1, 2, 3, 4, 5],
    outputs: &[
        ((B, 7), 0, 0),
        ((G, 5), 0, 1),
        ((B, 5), 1, 0),
        ((B, 6), 1, 1),
        ((B, 7), 1, 2),
        ((B, 4), 2, 0),
        ((H, 6), 2, 1),
        ((E, 3), 3, 0),
        ((E, 4), 3, 1),
        ((E, 5), 3, 2),
        ((H, 3), 4, 0),
        ((H, 4), 4, 1),
        ((H, 5), 4, 2),
        ((L, 3), 5, 0),
        ((L, 4), 5, 1),
        ((L, 5), 5, 2),
    ],
    external: [
        Some((D, 0)),
        Some((D, 1)),
        Some((D, 2)),
        Some((D, 3)),
        Some((E, 4)),
        Some((E, 5)),
        Some((E, 6)),
        Some((E, 7)),
    ],
    changes: &[
        (B, 0xFF, 0, 0),
        (E, 0x01, 1, 0),
        (J, 0x7F, 1, 1),
        (K, 0xFF, 2, 0),
    ],
    serial: &[
        SerialPort {
            base: 0xC0,
            rx: (E, 0),
            tx: (E, 1),
        },
        SerialPort {
            base: 0xC8,
            rx: (D, 2),
            tx: (D, 3),
        },
        SerialPort {
            base: 0xD0,
            rx: (H, 0),
            tx: (H, 1),
        },
        SerialPort {
            base: 0x130,
            rx: (J, 0),
            tx: (J, 1),
        },
    ],
    spi: [(B, 1), (B, 2), (B, 3)],
    i2c: [(D, 0), (D, 1)],
    return_bytes: 3,
    interrupts: &[
        external(0, 0x02),
        external(1, 0x04),
        external(2, 0x06),
        external(3, 0x08),
        external(4, 0x0A),
        external(5, 0x0C),
        external(6, 0x0E),
        external(7, 0x10),
        pins(0, 0x12),
        pins(1, 0x14),
        pins(2, 0x16),
        timer(2, 1, 0x1A),
        timer(2, 2, 0x1C),
        timer(2, 0, 0x1E),
        timer(1, 5, 0x20),
        timer(1, 1, 0x22),
        timer(1, 2, 0x24),
        timer(1, 3, 0x26),
        timer(1, 0, 0x28),
        timer(0, 1, 0x2A),
        timer(0, 2, 0x2C),
        timer(0, 0, 0x2E),
        spi(0x30),
        serial(0xC0, 7, 0x32),
        serial(0xC0, 5, 0x34),
        serial(0xC0, 6, 0x36),
        adc(0x3A),
        timer(3, 5, 0x3E),
        timer(3, 1, 0x40),
        timer(3, 2, 0x42),
        timer(3, 3, 0x44),
        timer(3, 0, 0x46),
        serial(0xC8, 7, 0x48),
        serial(0xC8, 5, 0x4A),
        serial(0xC8, 6, 0x4C),
        i2c(0x4E),
        timer(4, 5, 0x52),
        timer(4, 1, 0x54),
        timer(4, 2, 0x56),
        timer(4, 3, 0x58),
        timer(4, 0, 0x5A),
        timer(5, 5, 0x5C),
        timer(5, 1, 0x5E),
        timer(5, 2, 0x60),
        timer(5, 3, 0x62),
        timer(5, 0, 0x64),
        serial(0xD0, 7, 0x66),
        serial(0xD0, 5, 0x68),
        serial(0xD0, 6, 0x6A),
        serial(0x130, 7, 0x6C),
        serial(0x130, 5, 0x6E),
        serial(0x130, 6, 0x70),
    ],
};

/// Timer4 is one of its own kind, with its flags in other places.
static MEGA32U4: Chip = Chip {
    ports: 0b1_1111,
    ram_start: 0x100,
    timers: &[0, 1, 3, 4],
    outputs: &[
        ((B, 7), 0, 0),
        ((D, 0), 0, 1),
        ((B, 5), 1, 0),
        ((B, 6), 1, 1),
        ((B, 7), 1, 2),
        ((C, 6), 3, 0),
        ((C, 7), 4, 0),
        ((B, 6), 4, 1),
        ((D, 7), 4, 2),
    ],
    external: [
        Some((D, 0)),
        Some((D, 1)),
        Some((D, 2)),
        Some((D, 3)),
        None,
        None,
        Some((E, 6)),
        None,
    ],
    changes: &[(B, 0xFF, 0, 0)],
    serial: &[SerialPort {
        base: 0xC8,
        rx: (D, 2),
        tx: (D, 3),
    }],
    spi: [(B, 1), (B, 2), (B, 3)],
    i2c: [(D, 0), (D, 1)],
    return_bytes: 2,
    interrupts: &[
        external(0, 0x02),
        external(1, 0x04),
        external(2, 0x06),
        external(3, 0x08),
        external(6, 0x0E),
        pins(0, 0x12),
        timer(1, 5, 0x20),
        timer(1, 1, 0x22),
        timer(1, 2, 0x24),
        timer(1, 3, 0x26),
        timer(1, 0, 0x28),
        timer(0, 1, 0x2A),
        timer(0, 2, 0x2C),
        timer(0, 0, 0x2E),
        spi(0x30),
        serial(0xC8, 7, 0x32),
        serial(0xC8, 5, 0x34),
        serial(0xC8, 6, 0x36),
        adc(0x3A),
        timer(3, 5, 0x3E),
        timer(3, 1, 0x40),
        timer(3, 2, 0x42),
        timer(3, 3, 0x44),
        timer(3, 0, 0x46),
        i2c(0x48),
        timer(4, 6, 0x4C),
        timer(4, 5, 0x4E),
        timer(4, 7, 0x50),
        timer(4, 2, 0x52),
    ],
};

impl Chip {
    pub fn of(variant: McuVariant) -> &'static Self {
        match variant {
            McuVariant::ATtiny85 => &TINY85,
            McuVariant::ATmega2560 => &MEGA2560,
            McuVariant::ATmega32U4 => &MEGA32U4,
            _ => &MEGA328,
        }
    }

    pub const fn has_port(&self, port: usize) -> bool {
        self.ports >> port & 1 != 0
    }

    /// The port a register belongs to, and which of its three it is: PIN, DDR or PORT.
    pub fn port_at(&self, addr: usize) -> Option<(usize, usize)> {
        let (port, which) = match addr {
            0x20..=0x34 => ([A, B, C, D, E, F, G][(addr - 0x20) / 3], (addr - 0x20) % 3),
            0x100..=0x10B => (H + (addr - 0x100) / 3, (addr - 0x100) % 3),
            _ => return None,
        };
        self.has_port(port).then_some((port, which))
    }

    /// The 16-bit timer a register belongs to, and the place in its registers.
    pub fn wide_timer_at(&self, addr: usize) -> Option<(usize, usize)> {
        let n = match addr & !0xF {
            0x80 => 1,
            0x90 => 3,
            0xA0 => 4,
            0x120 => 5,
            _ => return None,
        };
        let is_wide = n != 4 || self.timers.contains(&5);
        (self.timers.contains(&n) && is_wide && addr & 0xF < 0xE).then_some((n, addr & 0xF))
    }

    /// The port and pin that an Arduino with this chip calls `D7` or `A3`.
    pub fn arduino_pin(variant: McuVariant, analog: bool, n: usize) -> Option<Pin> {
        let run = |port: usize, first: usize, from: usize| Some((port, first + n - from));
        let down = |port: usize, last: usize, from: usize| Some((port, last - (n - from)));
        match (variant, analog) {
            (McuVariant::ATmega328P, true) if n < 6 => run(C, 0, 0),
            (McuVariant::ATmega328P, false) => match n {
                0..=7 => run(D, 0, 0),
                8..=13 => run(B, 0, 8),
                _ => None,
            },
            (McuVariant::ATmega2560, true) => match n {
                0..=7 => run(F, 0, 0),
                8..=15 => run(K, 0, 8),
                _ => None,
            },
            (McuVariant::ATmega2560, false) => match n {
                0..=21 => Some(
                    [
                        (E, 0),
                        (E, 1),
                        (E, 4),
                        (E, 5),
                        (G, 5),
                        (E, 3),
                        (H, 3),
                        (H, 4),
                        (H, 5),
                        (H, 6),
                        (B, 4),
                        (B, 5),
                        (B, 6),
                        (B, 7),
                        (J, 1),
                        (J, 0),
                        (H, 1),
                        (H, 0),
                        (D, 3),
                        (D, 2),
                        (D, 1),
                        (D, 0),
                    ][n],
                ),
                22..=29 => run(A, 0, 22),
                30..=37 => down(C, 7, 30),
                38 => Some((D, 7)),
                39..=41 => down(G, 2, 39),
                42..=49 => down(L, 7, 42),
                50..=53 => down(B, 3, 50),
                _ => None,
            },
            (McuVariant::ATmega32U4, true) => [
                (F, 7),
                (F, 6),
                (F, 5),
                (F, 4),
                (F, 1),
                (F, 0),
                (D, 4),
                (D, 7),
                (B, 4),
                (B, 5),
                (B, 6),
                (D, 6),
            ]
            .get(n)
            .copied(),
            (McuVariant::ATmega32U4, false) => [
                (D, 2),
                (D, 3),
                (D, 1),
                (D, 0),
                (D, 4),
                (C, 6),
                (D, 7),
                (E, 6),
                (B, 4),
                (B, 5),
                (B, 6),
                (B, 7),
                (D, 6),
                (C, 7),
                (B, 3),
                (B, 1),
                (B, 2),
                (B, 0),
            ]
            .get(n)
            .copied(),
            _ => None,
        }
    }
}
