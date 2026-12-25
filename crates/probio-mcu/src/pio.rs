//! The programmable inputs and outputs of an RP2040: two blocks of four small processors that move
//! bits between pins and queues, one instruction in a cycle of their divided clock.

#![allow(clippy::cast_possible_truncation)]

use std::collections::VecDeque;

const INT: u32 = 3;
const EMPTY: u32 = 32;

/// A state machine.
#[derive(Debug, Clone)]
struct Machine {
    enabled: bool,
    clock: u32,
    exec: u32,
    shift: u32,
    pins: u32,
    /// 256ths of a cycle that have passed of the divided clock.
    passed: u32,
    pc: u8,
    x: u32,
    y: u32,
    input: u32,
    input_bits: u32,
    output: u32,
    /// Bits already taken out of `output`: 32 is an empty one.
    output_bits: u32,
    delay: u32,
    /// An instruction from elsewhere than the program, that comes next.
    forced: Option<u16>,
    /// It set a flag and waits until someone clears it.
    waits: bool,
    /// It can't go on for now.
    stuck: bool,
    send: VecDeque<u32>,
    received: VecDeque<u32>,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            enabled: false,
            clock: 1 << 16,
            exec: 0x1_F000,
            shift: 0xC_0000,
            pins: 0x1400_0000,
            passed: 0,
            pc: 0,
            x: 0,
            y: 0,
            input: 0,
            input_bits: 0,
            output: 0,
            output_bits: EMPTY,
            delay: 0,
            forced: None,
            waits: false,
            stuck: false,
            send: VecDeque::new(),
            received: VecDeque::new(),
        }
    }
}

const fn or_32(bits: u32) -> u32 {
    if bits == 0 {
        32
    } else {
        bits
    }
}

const fn mask(bits: u32) -> u32 {
    if bits >= 32 {
        u32::MAX
    } else {
        (1 << bits) - 1
    }
}

impl Machine {
    const fn joined(&self) -> (bool, bool) {
        (self.shift >> 30 & 1 != 0, self.shift >> 31 != 0)
    }

    const fn send_room(&self) -> usize {
        match self.joined() {
            (true, _) => 8,
            (_, true) => 0,
            _ => 4,
        }
    }

    const fn receive_room(&self) -> usize {
        match self.joined() {
            (_, true) => 8,
            (true, _) => 0,
            _ => 4,
        }
    }

    const fn push_at(&self) -> u32 {
        or_32(self.shift >> 20 & 31)
    }

    const fn pull_at(&self) -> u32 {
        or_32(self.shift >> 25 & 31)
    }

    /// How many 256ths of a cycle one of its own takes.
    const fn period(&self) -> u32 {
        let whole = self.clock >> 16;
        let whole = if whole == 0 { 1 << 16 } else { whole };
        whole << 8 | self.clock >> 8 & 0xFF
    }

    fn restart(&mut self) {
        self.input = 0;
        self.input_bits = 0;
        self.output_bits = EMPTY;
        self.delay = 0;
        self.forced = None;
        self.waits = false;
    }

    fn pull(&mut self) -> bool {
        let Some(word) = self.send.pop_front() else {
            return false;
        };
        self.output = word;
        self.output_bits = 0;
        true
    }
}

/// How an instruction ended.
#[derive(PartialEq, Eq)]
enum End {
    Next,
    Jumped,
    Again,
}

/// A block of four state machines with their common program.
#[derive(Debug, Clone, Default)]
pub(crate) struct Pio {
    program: [u16; 32],
    machines: [Machine; 4],
    /// The flags the machines and the processor signal each other with.
    flags: u32,
    /// What it puts on the pins, and which it drives.
    pub level: u32,
    pub drives: u32,
    debug: u32,
    enable: [u32; 2],
    force: [u32; 2],
    /// How the pins were.
    seen: u32,
}

impl Pio {
    pub fn is_busy(&self) -> bool {
        self.machines
            .iter()
            .any(|m| m.enabled || m.forced.is_some())
    }

    /// For so many cycles none of the machines does anything.
    pub fn idle_for(&self, pads: u32) -> u32 {
        let idle = |m: &Machine| {
            if m.stuck && self.seen == pads || !m.enabled && m.forced.is_none() {
                return u32::MAX;
            }
            if !m.enabled {
                return 0;
            }
            let counted = self
                .counts_down(m)
                .map_or(0, |(left, each)| u64::from(left) * each);
            let until = u64::from(m.period()) * (u64::from(m.delay) + 1 + counted);
            let left = until.saturating_sub(m.passed.into()).div_ceil(256);
            u32::try_from(left.saturating_sub(1)).unwrap_or(u32::MAX)
        };
        self.machines.iter().map(idle).min().unwrap_or(u32::MAX)
    }

    /// Programs wait by an instruction that jumps to itself until X or Y is 0. How often it still
    /// does, and how many cycles of the machine it takes each time.
    fn counts_down(&self, m: &Machine) -> Option<(u32, u64)> {
        let instruction = u32::from(self.program[usize::from(m.pc)]);
        let to_itself = instruction >> 13 == 0 && instruction & 31 == u32::from(m.pc);
        if !to_itself || m.forced.is_some() || m.pins >> 29 != 0 {
            return None;
        }
        let left = match instruction >> 5 & 7 {
            2 => m.x,
            4 => m.y,
            _ => return None,
        };
        Some((left, u64::from(instruction >> 8 & 31) + 1))
    }

    /// Let as many cycles pass, or fewer.
    pub fn skip(&mut self, cycles: u32) {
        for n in 0..4 {
            let counts = self.counts_down(&self.machines[n]);
            let in_y = self.program[usize::from(self.machines[n].pc)] >> 7 & 1 != 0;
            let m = &mut self.machines[n];
            if !m.enabled || cycles == 0 {
                continue;
            }
            let period = u64::from(m.period());
            let passed = u64::from(m.passed) + u64::from(cycles) * 256;
            m.passed = (passed % period) as u32;
            let steps = passed / period;
            let after = steps.saturating_sub(u64::from(m.delay));
            m.delay = u64::from(m.delay).saturating_sub(steps) as u32;
            if let (Some((_, each)), 1..) = (counts, after) {
                let times = ((after - 1) / each + 1) as u32;
                m.delay = (each - 1 - (after - 1) % each) as u32;
                let count = if in_y { &mut m.y } else { &mut m.x };
                *count = count.saturating_sub(times);
            }
        }
    }

    /// What some machine waited for may be there now.
    fn wake(&mut self) {
        for m in &mut self.machines {
            m.stuck = false;
        }
    }

    /// The pins, before anything else looks at them.
    pub fn notice(&mut self, pads: u32) {
        if self.seen != pads {
            self.seen = pads;
            self.wake();
        }
    }

    /// `pads` is how the pins are.
    pub fn tick(&mut self, pads: u32) {
        for n in 0..4 {
            let m = &mut self.machines[n];
            if !m.enabled {
                if m.forced.is_some() {
                    self.step(n, pads);
                }
                continue;
            }
            m.passed += 256;
            let period = m.period();
            if m.passed >= period {
                m.passed -= period;
                self.step(n, pads);
            }
        }
    }

    fn step(&mut self, n: usize, pads: u32) {
        let m = &mut self.machines[n];
        if m.delay > 0 {
            m.delay -= 1;
            return;
        }
        let forced = m.forced.take();
        let instruction = forced.unwrap_or(self.program[usize::from(m.pc)]);
        let refills = m.shift >> 17 & 1 != 0 && instruction >> 13 != INT as u16;
        if refills && m.output_bits >= m.pull_at() {
            m.pull();
        }
        let empty = m.output_bits;
        let side_bits = m.pins >> 29;
        let extra = u32::from(instruction >> 8 & 31);
        self.set_side(n, extra, side_bits);
        let flags = self.flags;
        let end = self.execute(n, instruction, pads);
        if flags != self.flags {
            self.wake();
        }
        let m = &mut self.machines[n];
        // To fetch the next word takes a cycle of its own, after which it goes on.
        m.stuck = end == End::Again && m.output_bits == empty;
        if end == End::Again {
            m.forced = m.forced.or(forced);
            return;
        }
        m.delay = extra & mask(5 - side_bits.min(5));
        if end == End::Next && forced.is_none() {
            m.pc = if u32::from(m.pc) == m.exec >> 12 & 31 {
                (m.exec >> 7 & 31) as u8
            } else {
                (m.pc + 1) & 31
            };
        }
    }

    /// The pins an instruction sets besides what it does.
    fn set_side(&mut self, n: usize, extra: u32, bits: u32) {
        let m = &self.machines[n];
        if bits == 0 {
            return;
        }
        let mut count = bits.min(5);
        let mut value = extra >> (5 - count);
        if m.exec >> 30 & 1 != 0 {
            count -= 1;
            if value >> count & 1 == 0 {
                return;
            }
            value &= mask(count);
        }
        let base = m.pins >> 10 & 31;
        let directions = m.exec >> 29 & 1 != 0;
        self.put(directions, base, count, value);
    }

    fn put(&mut self, directions: bool, base: u32, count: u32, value: u32) {
        let pins = mask(count).rotate_left(base);
        let value = (value & mask(count)).rotate_left(base);
        let to = if directions {
            &mut self.drives
        } else {
            &mut self.level
        };
        *to = *to & !pins | value;
    }

    /// The number of a flag. With the highest bit set, each machine has another.
    const fn flag(n: usize, index: u32) -> u32 {
        if index & 16 != 0 {
            index & 4 | (index + n as u32) & 3
        } else {
            index & 7
        }
    }

    #[allow(clippy::too_many_lines)]
    fn execute(&mut self, n: usize, instruction: u16, pads: u32) -> End {
        let word = u32::from(instruction);
        let (kind, low) = (word >> 5 & 7, word & 31);
        let m = &mut self.machines[n];
        let in_pins = pads.rotate_right(m.pins >> 15 & 31);
        match word >> 13 {
            // JMP
            0 => {
                let goes = match kind {
                    0 => true,
                    1 => m.x == 0,
                    2 => {
                        m.x = m.x.wrapping_sub(1);
                        m.x != u32::MAX
                    }
                    3 => m.y == 0,
                    4 => {
                        m.y = m.y.wrapping_sub(1);
                        m.y != u32::MAX
                    }
                    5 => m.x != m.y,
                    6 => pads >> (m.exec >> 24 & 31) & 1 != 0,
                    _ => m.output_bits < m.pull_at(),
                };
                if goes {
                    m.pc = low as u8;
                    return End::Jumped;
                }
            }
            // WAIT
            1 => {
                let wanted = kind >> 2 != 0;
                let flag = Self::flag(n, low);
                let now = match kind & 3 {
                    0 => pads >> low & 1 != 0,
                    1 => in_pins >> low & 1 != 0,
                    2 => self.flags >> flag & 1 != 0,
                    _ => wanted,
                };
                if now != wanted {
                    return End::Again;
                }
                if kind & 3 == 2 && wanted {
                    self.flags &= !(1 << flag);
                }
            }
            // IN
            2 => {
                let bits = or_32(low);
                let pushes = m.shift >> 16 & 1 != 0 && m.input_bits + bits >= m.push_at();
                if pushes && m.received.len() >= m.receive_room() {
                    self.debug |= 1 << n;
                    return End::Again;
                }
                let data = match kind {
                    0 => in_pins,
                    1 => m.x,
                    2 => m.y,
                    6 => m.input,
                    7 => m.output,
                    _ => 0,
                } & mask(bits);
                m.input = if m.shift >> 18 & 1 != 0 {
                    (u64::from(m.input) >> bits) as u32 | data << (32 - bits)
                } else {
                    (u64::from(m.input) << bits) as u32 | data
                };
                m.input_bits = (m.input_bits + bits).min(32);
                if pushes {
                    m.received.push_back(m.input);
                    m.input = 0;
                    m.input_bits = 0;
                }
            }
            // OUT
            INT => {
                if m.shift >> 17 & 1 != 0 && m.output_bits >= m.pull_at() {
                    if !m.pull() {
                        self.debug |= 1 << (24 + n);
                    }
                    return End::Again;
                }
                let bits = or_32(low);
                let data = if m.shift >> 19 & 1 != 0 {
                    let data = m.output & mask(bits);
                    m.output = (u64::from(m.output) >> bits) as u32;
                    data
                } else {
                    let data = m.output >> (32 - bits);
                    m.output = (u64::from(m.output) << bits) as u32;
                    data
                };
                m.output_bits = (m.output_bits + bits).min(32);
                let (base, count) = (m.pins & 31, m.pins >> 20 & 63);
                match kind {
                    0 | 4 => self.put(kind == 4, base, count.min(32), data),
                    1 => m.x = data,
                    2 => m.y = data,
                    5 => {
                        m.pc = (data & 31) as u8;
                        return End::Jumped;
                    }
                    6 => {
                        m.input = data;
                        m.input_bits = bits;
                    }
                    7 => m.forced = Some(data as u16),
                    _ => {}
                }
            }
            // PULL
            4 if kind & 4 != 0 => {
                let (only_empty, waits) = (kind & 2 != 0, kind & 1 != 0);
                if only_empty && m.output_bits < m.pull_at()
                    || m.shift >> 17 & 1 != 0 && m.output_bits == 0
                {
                    return End::Next;
                }
                if !m.pull() {
                    if waits {
                        self.debug |= 1 << (24 + n);
                        return End::Again;
                    }
                    m.output = m.x;
                    m.output_bits = 0;
                }
            }
            // PUSH
            4 => {
                let (only_full, waits) = (kind & 2 != 0, kind & 1 != 0);
                if only_full && m.input_bits < m.push_at() {
                    return End::Next;
                }
                if m.received.len() < m.receive_room() {
                    m.received.push_back(m.input);
                } else {
                    self.debug |= 1 << n;
                    if waits {
                        return End::Again;
                    }
                }
                m.input = 0;
                m.input_bits = 0;
            }
            // MOV
            5 => {
                let level = (m.exec & 15) as usize;
                let queue = if m.exec >> 4 & 1 != 0 {
                    m.received.len()
                } else {
                    m.send.len()
                };
                let data = match low & 7 {
                    0 => in_pins,
                    1 => m.x,
                    2 => m.y,
                    5 if queue < level => u32::MAX,
                    6 => m.input,
                    7 => m.output,
                    _ => 0,
                };
                let data = match low >> 3 {
                    1 => !data,
                    2 => data.reverse_bits(),
                    _ => data,
                };
                match kind {
                    0 => {
                        let (base, count) = (m.pins & 31, m.pins >> 20 & 63);
                        self.put(false, base, count.min(32), data);
                    }
                    1 => m.x = data,
                    2 => m.y = data,
                    4 => m.forced = Some(data as u16),
                    5 => {
                        m.pc = (data & 31) as u8;
                        return End::Jumped;
                    }
                    6 => {
                        m.input = data;
                        m.input_bits = 0;
                    }
                    7 => {
                        m.output = data;
                        m.output_bits = 0;
                    }
                    _ => {}
                }
            }
            // IRQ
            6 => {
                let flag = 1 << Self::flag(n, low);
                if kind & 2 != 0 {
                    self.flags &= !flag;
                } else if m.waits {
                    if self.flags & flag != 0 {
                        return End::Again;
                    }
                    m.waits = false;
                } else {
                    self.flags |= flag;
                    if kind & 1 != 0 {
                        m.waits = true;
                        return End::Again;
                    }
                }
            }
            // SET
            _ => match kind {
                0 | 4 => {
                    let (base, count) = (m.pins >> 5 & 31, m.pins >> 26 & 7);
                    self.put(kind == 4, base, count, low);
                }
                1 => m.x = low,
                2 => m.y = low,
                _ => {}
            },
        }
        End::Next
    }

    /// Whether the queue of a machine has something for the DMA to do: room, or a word.
    pub fn wants(&self, n: usize, receives: bool) -> bool {
        let m = &self.machines[n];
        if receives {
            !m.received.is_empty()
        } else {
            m.send.len() < m.send_room()
        }
    }

    fn raw_interrupts(&self) -> u32 {
        (0..4).fold(self.flags << 8 & 0xF00, |all, n| {
            all | u32::from(self.wants(n, true)) << n | u32::from(self.wants(n, false)) << (4 + n)
        })
    }

    /// Its two lines to the processor.
    pub fn interrupts(&self) -> [bool; 2] {
        if self.enable == [0; 2] && self.force == [0; 2] {
            return [false; 2];
        }
        let raw = self.raw_interrupts();
        [0, 1].map(|k| (raw & self.enable[k] | self.force[k]) != 0)
    }

    pub fn look(&self, offset: u32) -> u32 {
        let each = |bits: &dyn Fn(&Machine) -> u32, apart: usize| {
            let all = self.machines.iter().enumerate();
            all.fold(0, |word, (n, m)| word | bits(m) << (n * apart))
        };
        match offset {
            0x00 => each(&|m| u32::from(m.enabled), 1),
            0x04 => {
                each(&|m| u32::from(m.received.len() >= m.receive_room()), 1)
                    | each(&|m| u32::from(m.received.is_empty()), 1) << 8
                    | each(&|m| u32::from(m.send.len() >= m.send_room()), 1) << 16
                    | each(&|m| u32::from(m.send.is_empty()), 1) << 24
            }
            0x08 => self.debug,
            0x0C => each(&|m| (m.send.len() | m.received.len() << 4) as u32, 8),
            0x20..=0x2C => {
                let m = &self.machines[(offset as usize - 0x20) / 4];
                m.received.front().copied().unwrap_or(0)
            }
            0x30 => self.flags,
            0x3C => self.level,
            0x40 => self.drives,
            0x44 => 0x0020_0404,
            0xC8..=0x124 => {
                let at = offset - 0xC8;
                let m = &self.machines[(at / 0x18) as usize];
                match at % 0x18 {
                    0x00 => m.clock,
                    0x04 => m.exec & !(1 << 31) | u32::from(m.forced.is_some()) << 31,
                    0x08 => m.shift,
                    0x0C => u32::from(m.pc),
                    0x10 => u32::from(m.forced.unwrap_or(self.program[usize::from(m.pc)])),
                    _ => m.pins,
                }
            }
            0x128 => self.raw_interrupts(),
            0x12C | 0x138 => self.enable[usize::from(offset == 0x138)],
            0x130 | 0x13C => self.force[usize::from(offset == 0x13C)],
            0x134 | 0x140 => {
                let k = usize::from(offset == 0x140);
                self.raw_interrupts() & self.enable[k] | self.force[k]
            }
            _ => 0,
        }
    }

    pub fn read(&mut self, offset: u32) -> u32 {
        let val = self.look(offset);
        if let 0x20..=0x2C = offset {
            let n = (offset as usize - 0x20) / 4;
            if self.machines[n].received.pop_front().is_none() {
                self.debug |= 1 << (8 + n);
            }
            self.wake();
        }
        val
    }

    pub fn write(&mut self, offset: u32, val: u32, pads: u32) {
        self.wake();
        match offset {
            0x00 => {
                for (n, m) in self.machines.iter_mut().enumerate() {
                    m.enabled = val >> n & 1 != 0;
                    if val >> (4 + n) & 1 != 0 {
                        m.restart();
                    }
                    if val >> (8 + n) & 1 != 0 {
                        m.passed = 0;
                    }
                }
            }
            0x08 => self.debug &= !val,
            0x10..=0x1C => {
                let n = (offset as usize - 0x10) / 4;
                let m = &mut self.machines[n];
                if m.send.len() < m.send_room() {
                    m.send.push_back(val);
                } else {
                    self.debug |= 1 << (16 + n);
                }
            }
            0x30 => self.flags &= !val,
            0x34 => self.flags |= val & 0xFF,
            0x48..=0xC4 => self.program[(offset as usize - 0x48) / 4] = val as u16,
            0xC8..=0x124 => {
                let at = offset - 0xC8;
                let n = (at / 0x18) as usize;
                let m = &mut self.machines[n];
                match at % 0x18 {
                    0x00 => m.clock = val,
                    0x04 => m.exec = val,
                    0x08 => {
                        if (m.shift ^ val) >> 30 != 0 {
                            m.send.clear();
                            m.received.clear();
                        }
                        m.shift = val;
                    }
                    0x10 => {
                        m.forced = Some(val as u16);
                        m.delay = 0;
                        // It doesn't wait for the clock of the machine.
                        self.step(n, pads);
                        self.machines[n].delay = 0;
                    }
                    0x14 => m.pins = val,
                    _ => {}
                }
            }
            0x12C | 0x138 => self.enable[usize::from(offset == 0x138)] = val & 0xFFF,
            0x130 | 0x13C => self.force[usize::from(offset == 0x13C)] = val & 0xFFF,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The program for WS2812 lights from the examples of its maker.
    #[test]
    fn it_times_the_pulses_of_a_ws2812() {
        let mut pio = Pio::default();
        for (n, word) in [0x6321, 0x1223, 0x1200, 0xA242].into_iter().enumerate() {
            pio.write(0x48 + 4 * n as u32, word, 0);
        }
        pio.write(0xC8, 1 << 16, 0);
        pio.write(0xCC, 3 << 12, 0);
        pio.write(0xD0, 24 << 25 | 1 << 30 | 1 << 17, 0);
        pio.write(0xDC, 1 << 29 | 5 << 10 | 1 << 26 | 5 << 5, 0);
        // Pin 5 becomes an output.
        pio.write(0xD8, 0xE081, 0);
        assert_eq!(pio.drives, 1 << 5);
        pio.write(0x10, 0xA0_0001 << 8, 0);
        pio.write(0x00, 1, 0);
        let mut pulses = Vec::new();
        let mut high = 0;
        for _ in 0..300 {
            pio.tick(0);
            if pio.level >> 5 & 1 != 0 {
                high += 1;
            } else if high > 0 {
                pulses.push(high);
                high = 0;
            }
        }
        let bits: Vec<_> = (0..24)
            .map(|k| if 0xA0_0001 >> (23 - k) & 1 != 0 { 6 } else { 3 })
            .collect();
        assert_eq!(pulses, bits);
        assert!(pio.look(0x08) >> 24 & 1 != 0, "it waits for more");
    }

    #[test]
    fn it_shifts_in_and_signals() {
        let mut pio = Pio::default();
        // in pins, 8; push; irq 1
        for (n, word) in [0x4008, 0x8020, 0xC001, 0x0003].into_iter().enumerate() {
            pio.write(0x48 + 4 * n as u32, word, 0);
        }
        pio.write(0xDC, 4 << 15, 0);
        pio.write(0xD0, 0, 0);
        pio.write(0x12C, 1 << 9, 0);
        pio.write(0x00, 1, 0);
        for _ in 0..8 {
            pio.tick(0xA50);
        }
        assert_eq!(pio.read(0x20), 0xA5);
        assert_eq!(pio.interrupts(), [true, false]);
        pio.write(0x30, 2, 0);
        assert_eq!(pio.interrupts(), [false, false]);
    }

    /// To pass over the cycles in which nothing happens must not change what happens.
    #[test]
    fn cycles_passed_over_make_no_difference() {
        let mut seed = 0x2545_F491_u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for round in 0..3000 {
            let mut each = Pio::default();
            for n in 0..32 {
                let mut word = random() & 0xFFFF;
                if n % 4 == 1 {
                    word = 0x0040 | word & 0x1F80 | n; // often one that waits by jumping to itself
                }
                each.write(0x48 + 4 * n, word, 0);
            }
            each.write(0xC8, (1 + random() % 5) << 16 | random() & 0xFF00, 0);
            each.write(0xD0, 0xC_0000 | random() & 0x3 << 16, 0);
            each.write(0xDC, 0x1400_0000 | (random() & 1) << 29, 0);
            each.write(0x00, 3, 0);
            let mut over = each.clone();
            let (mut pads, mut left) = (0, 0);
            for at in 0..400 {
                if random() % 32 == 0 {
                    over.skip_and_tick(&mut left, 0, pads);
                    pads = random();
                    let word = random() % 16;
                    each.write(0x10, word, pads);
                    over.write(0x10, word, pads);
                }
                each.tick(pads);
                left += 1;
                over.skip_and_tick(&mut left, 1, pads);
                assert_eq!(each.level, over.level, "round {round}, cycle {at}");
                if random() % 8 == 0 {
                    over.skip_and_tick(&mut left, 0, pads);
                    let (a, b) = (&each.machines[0], &over.machines[0]);
                    assert_eq!((a.pc, a.x, a.y, a.delay), (b.pc, b.x, b.y, b.delay));
                }
            }
        }
    }

    impl Pio {
        /// Act in the last of the cycles that are left if it is the time, or let them pass.
        fn skip_and_tick(&mut self, left: &mut u32, keep: u32, pads: u32) {
            self.notice(pads);
            if *left > 0 && self.idle_for(pads) < *left {
                self.skip(*left - 1);
                self.tick(pads);
                *left = 0;
            } else if keep == 0 {
                self.skip(*left);
                *left = 0;
            }
        }
    }
}
