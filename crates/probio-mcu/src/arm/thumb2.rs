//! What a Cortex-M3 and M4 understand beyond a Cortex-M0: the long instructions of ARMv7-M, those
//! that depend on a condition, and on an M4 the ones for signals and for floating point.

use super::ArmM0Mcu;

/// A shift as instructions name it, and the last bit that fell out.
fn shifted(val: u32, kind: u32, by: u32, carry: bool) -> (u32, bool) {
    let wide = u64::from(val);
    match (kind, by) {
        (_, 0) => (val, carry),
        (0, 1..=32) => ((wide << by) as u32, wide << by >> 32 & 1 != 0),
        (1, 1..=32) => ((wide >> by) as u32, wide >> (by - 1) & 1 != 0),
        (0 | 1, _) => (0, false),
        (2, _) => {
            let by = by.min(32);
            let long = i64::from(val as i32);
            ((long >> by) as u32, long >> (by - 1) & 1 != 0)
        }
        _ => {
            let turned = val.rotate_right(by % 32);
            (turned, turned >> 31 != 0)
        }
    }
}

/// How instructions with a fixed shift write it. A turn by 0 is one by a bit through the carry.
fn shifted_by_field(val: u32, kind: u32, by: u32, carry: bool) -> (u32, bool) {
    match (kind, by) {
        (3, 0) => (u32::from(carry) << 31 | val >> 1, val & 1 != 0),
        (1 | 2, 0) => shifted(val, kind, 32, carry),
        _ => shifted(val, kind, by, carry),
    }
}

/// A constant of 12 bits: a byte, repeated or turned.
fn expanded(imm: u32, carry: bool) -> (u32, bool) {
    let byte = imm & 0xFF;
    match imm >> 8 {
        0 => (byte, carry),
        1 => (byte * 0x0001_0001, carry),
        2 => (byte * 0x0100_0100, carry),
        3 => (byte * 0x0101_0101, carry),
        _ => {
            let turned = (0x80 | imm & 0x7F).rotate_right(imm >> 7);
            (turned, turned >> 31 != 0)
        }
    }
}

const fn bits(word: u32, from: u32, count: u32) -> u32 {
    word >> from & (u32::MAX >> (32 - count))
}

const fn signed(val: u32, count: u32) -> i32 {
    (val << (32 - count)) as i32 >> (32 - count)
}

/// The nearest value of so many bits, and whether that is another one.
fn saturated(val: i64, low: i64, high: i64) -> (u32, bool) {
    let kept = val.clamp(low, high);
    (kept as u32, kept != val)
}

const fn half(val: u32, upper: bool) -> i32 {
    (if upper { val >> 16 } else { val }) as i16 as i32
}

impl ArmM0Mcu {
    fn reg(&self, n: u32) -> u32 {
        self.cpu.regs[(n & 15) as usize]
    }

    fn set(&mut self, n: u32, val: u32) {
        self.cpu.regs[(n & 15) as usize] = val;
    }

    fn unknown(&mut self, pc: u32, code: u32) -> u32 {
        self.cpu.regs[15] = pc;
        self.stop(&format!("unsupported instruction 0x{code:08X}"));
        1
    }

    /// Whether this one runs, in a group whose instructions depend on a condition.
    pub(super) fn condition_holds(&mut self) -> bool {
        let it = self.cpu.it;
        if it.trailing_zeros() >= 4 {
            return true;
        }
        self.cpu.it = if it.trailing_zeros() >= 3 {
            0
        } else {
            it & 0xE0 | (it & 0x1F) << 1 & 0x1F
        };
        self.cond_passed(u16::from(it >> 4))
    }

    /// The short instructions a Cortex-M0 does not have. None if it is not one of them.
    pub(super) fn step_short(&mut self, pc: u32, insn: u16) -> Option<u32> {
        if insn & 0xF500 == 0xB100 {
            // CBZ and CBNZ
            let zero = self.cpu.regs[usize::from(insn & 7)] == 0;
            if zero == (insn & 0x0800 != 0) {
                return Some(1);
            }
            let by = u32::from(insn >> 9 & 1) << 6 | u32::from(insn >> 3 & 0x1F) << 1;
            self.cpu.regs[15] = pc.wrapping_add(4 + by);
            return Some(3);
        }
        if insn & 0xFF00 == 0xBF00 && insn & 0xF != 0 {
            self.cpu.it = insn as u8;
            return Some(1);
        }
        None
    }

    /// An instruction of two half words, and the cycles it takes.
    pub(super) fn step_long(&mut self, pc: u32, first: u16, second: u16) -> u32 {
        let (a, b) = (u32::from(first), u32::from(second));
        let code = a << 16 | b;
        let floating = a & 0xEC00 == 0xEC00 && matches!(b >> 8 & 0xF, 0xA | 0xB);
        match a >> 11 {
            _ if floating && a & 0x1000 == 0 => self
                .floating_point(pc, a, b)
                .unwrap_or_else(|| self.unknown(pc, code)),
            0b11101 if a & 0xFE40 == 0xE800 => self.load_store_many(pc, a, b),
            0b11101 if a & 0xFE40 == 0xE840 => self
                .load_store_two(pc, a, b)
                .unwrap_or_else(|| self.unknown(pc, code)),
            0b11101 if a & 0xFE00 == 0xEA00 => {
                let by = bits(b, 12, 3) << 2 | bits(b, 6, 2);
                let kind = bits(b, 4, 2);
                let rm = self.reg(b);
                let (operand, carry) = shifted_by_field(rm, kind, by, self.cpu.flag_c);
                if bits(a, 5, 4) == 6 {
                    // PKHBT and PKHTB
                    let rn = self.reg(a);
                    let whole = if kind & 2 == 0 {
                        rn & 0xFFFF | operand & 0xFFFF_0000
                    } else {
                        rn & 0xFFFF_0000 | operand & 0xFFFF
                    };
                    self.set(b >> 8, whole);
                    return 1;
                }
                self.data(a, b, operand, carry)
                    .unwrap_or_else(|| self.unknown(pc, code))
            }
            0b11110 if b & 0x8000 != 0 => self.branch_or_system(pc, a, b),
            0b11110 => {
                let imm = bits(a, 10, 1) << 11 | bits(b, 12, 3) << 8 | b & 0xFF;
                let done = if a & 1 << 9 == 0 {
                    let (operand, carry) = expanded(imm, self.cpu.flag_c);
                    self.data(a, b, operand, carry)
                } else {
                    self.plain_constant(pc, a, b, imm)
                };
                done.unwrap_or_else(|| self.unknown(pc, code))
            }
            _ if a & 0xFE00 == 0xF800 => self
                .load_store_one(pc, a, b)
                .unwrap_or_else(|| self.unknown(pc, code)),
            _ if a & 0xFF00 == 0xFA00 && b >> 12 == 0xF => self
                .on_registers(a, b)
                .unwrap_or_else(|| self.unknown(pc, code)),
            _ if a & 0xFF00 == 0xFB00 => self
                .multiply(a, b)
                .unwrap_or_else(|| self.unknown(pc, code)),
            _ => self.unknown(pc, code),
        }
    }

    /// The sixteen operations on a register and a shifted register or constant.
    fn data(&mut self, a: u32, b: u32, operand: u32, carry: bool) -> Option<u32> {
        let (rn, rd) = (a & 15, bits(b, 8, 4));
        let flags = a & 1 << 4 != 0;
        let x = self.reg(rn);
        let logic = match bits(a, 5, 4) {
            0 => x & operand,
            1 => x & !operand,
            2 if rn == 15 => operand,
            2 => x | operand,
            3 if rn == 15 => !operand,
            3 => x | !operand,
            4 => x ^ operand,
            op => {
                let was = self.cpu_flags();
                let borrow = self.cpu.flag_c;
                let sum = match op {
                    8 => self.add_with_carry(x, operand, false),
                    10 => self.add_with_carry(x, operand, borrow),
                    11 => self.add_with_carry(x, !operand, borrow),
                    13 => self.add_with_carry(x, !operand, true),
                    14 => self.add_with_carry(!x, operand, true),
                    _ => return None,
                };
                if !flags {
                    self.set_flags(was);
                }
                if rd != 15 {
                    self.set(rd, sum);
                }
                return Some(1);
            }
        };
        if flags {
            self.set_nz(logic);
            self.cpu.flag_c = carry;
        }
        if rd != 15 {
            self.set(rd, logic);
        }
        Some(1)
    }

    fn cpu_flags(&self) -> u32 {
        u32::from(self.cpu.flag_n) << 31
            | u32::from(self.cpu.flag_z) << 30
            | u32::from(self.cpu.flag_c) << 29
            | u32::from(self.cpu.flag_v) << 28
    }

    fn plain_constant(&mut self, pc: u32, a: u32, b: u32, imm: u32) -> Option<u32> {
        let (rn, rd) = (a & 15, bits(b, 8, 4));
        let base = if rn == 15 {
            pc.wrapping_add(4) & !3
        } else {
            self.reg(rn)
        };
        let (from, count) = (bits(b, 12, 3) << 2 | bits(b, 6, 2), b & 0x1F);
        let mask = |count: u32| u32::MAX >> (32 - count);
        let result = match bits(a, 4, 5) {
            0x00 => base.wrapping_add(imm),
            0x0A => base.wrapping_sub(imm),
            0x04 => rn << 12 | imm,
            0x0C => self.reg(rd) & 0xFFFF | (rn << 12 | imm) << 16,
            // SSAT and USAT, of one value or of two halves
            op @ (0x10 | 0x12 | 0x18 | 0x1A) => {
                let is_signed = op < 0x18;
                let count = if is_signed { count + 1 } else { count };
                let (low, high) = if is_signed {
                    (-(1_i64 << (count - 1)), (1_i64 << (count - 1)) - 1)
                } else {
                    (0, (1_i64 << count) - 1)
                };
                if op & 2 != 0 && from == 0 {
                    let (lower, cut) = saturated(i64::from(half(base, false)), low, high);
                    let (upper, cut2) = saturated(i64::from(half(base, true)), low, high);
                    self.cpu.saturated |= cut || cut2;
                    upper << 16 | lower & 0xFFFF
                } else {
                    let (val, _) = shifted_by_field(base, op & 2, from, false);
                    let (val, cut) = saturated(i64::from(val as i32), low, high);
                    self.cpu.saturated |= cut;
                    val
                }
            }
            // SBFX and UBFX
            0x14 if from + count < 32 => signed(base >> from, count + 1) as u32,
            0x1C if from + count < 32 => base >> from & mask(count + 1),
            // BFI and BFC
            0x16 if count >= from => {
                let field = mask(count + 1 - from) << from;
                let new = if rn == 15 { 0 } else { base << from };
                self.reg(rd) & !field | new & field
            }
            _ => return None,
        };
        self.set(rd, result);
        Some(1)
    }

    fn branch_or_system(&mut self, pc: u32, a: u32, b: u32) -> u32 {
        let (s, j1, j2) = (bits(a, 10, 1), bits(b, 13, 1), bits(b, 11, 1));
        let here = pc.wrapping_add(4);
        if b & 0x1000 == 0 {
            if b & 0x4000 != 0 {
                return self.unknown(pc, a << 16 | b);
            }
            let condition = bits(a, 6, 4);
            if condition >= 14 {
                if self.system_instruction(a as u16, b as u16) {
                    return 4;
                }
                if a & 0xFFF0 == 0xF7F0 {
                    self.cpu.regs[15] = pc;
                    self.stop("the program aborted: a panic or failed check");
                    return 1;
                }
                return self.unknown(pc, a << 16 | b);
            }
            if !self.cond_passed(condition as u16) {
                return 1;
            }
            let by = s << 19 | j2 << 18 | j1 << 17 | bits(a, 0, 6) << 11 | bits(b, 0, 11);
            self.cpu.regs[15] = here.wrapping_add((signed(by, 20) << 1) as u32);
            return 3;
        }
        let (i1, i2) = (!(j1 ^ s) & 1, !(j2 ^ s) & 1);
        let by = s << 23 | i1 << 22 | i2 << 21 | bits(a, 0, 10) << 11 | bits(b, 0, 11);
        if b & 0x4000 != 0 {
            self.cpu.regs[14] = here | 1;
        }
        self.cpu.regs[15] = here.wrapping_add((signed(by, 24) << 1) as u32);
        3
    }

    /// Several words at once must lie where words do.
    fn is_aligned(&mut self, pc: u32, at: u32) -> bool {
        if at % 4 != 0 {
            self.cpu.regs[15] = pc;
            self.stop(&format!(
                "it moved several words at the odd address 0x{at:X}"
            ));
        }
        at % 4 == 0
    }

    fn load_store_many(&mut self, pc: u32, a: u32, b: u32) -> u32 {
        let (rn, count) = (a & 15, b.count_ones());
        let is_load = a & 1 << 4 != 0;
        let base = self.reg(rn);
        let down = bits(a, 7, 2) == 2;
        if !down && bits(a, 7, 2) != 1 {
            return self.unknown(pc, a << 16 | b);
        }
        let low = base.wrapping_sub(4 * count);
        let (mut at, after) = if down {
            (low, low)
        } else {
            (base, base.wrapping_add(4 * count))
        };
        if !self.is_aligned(pc, at) {
            return 1;
        }
        let mut target = None;
        for n in (0..16).filter(|n| b >> n & 1 != 0) {
            if is_load {
                let val = self.read_u32(at);
                if n == 15 {
                    target = Some(val);
                } else {
                    self.set(n, val);
                }
            } else {
                self.write_u32(at, if n == rn { base } else { self.reg(n) });
            }
            at = at.wrapping_add(4);
        }
        if a & 1 << 5 != 0 && !(is_load && b >> rn & 1 != 0) {
            self.set(rn, after);
        }
        if let Some(target) = target {
            self.jump(target);
            return 4 + count;
        }
        1 + count
    }

    /// Two registers at once, one that nobody else may have changed, and jumps through a table.
    fn load_store_two(&mut self, pc: u32, a: u32, b: u32) -> Option<u32> {
        let (rn, rt, second) = (a & 15, b >> 12, bits(b, 8, 4));
        let is_load = a & 1 << 4 != 0;
        let base = if rn == 15 {
            pc.wrapping_add(4)
        } else {
            self.reg(rn)
        };
        let offset = (b & 0xFF) * 4;
        if a & 0x0120 != 0 {
            let moved = if a & 1 << 7 != 0 {
                base.wrapping_add(offset)
            } else {
                base.wrapping_sub(offset)
            };
            let at = if a & 1 << 8 != 0 { moved } else { base };
            let at = if rn == 15 { at & !3 } else { at };
            if !self.is_aligned(pc, at) {
                return Some(1);
            }
            if is_load {
                let (x, y) = (self.read_u32(at), self.read_u32(at.wrapping_add(4)));
                self.set(rt, x);
                self.set(second, y);
            } else {
                self.write_u32(at, self.reg(rt));
                self.write_u32(at.wrapping_add(4), self.reg(second));
            }
            if a & 1 << 5 != 0 {
                self.set(rn, moved);
            }
            return Some(3);
        }
        if a & 1 << 7 == 0 {
            // LDREX and STREX. Nothing comes between the two but an interrupt, which lets go.
            let at = base.wrapping_add(offset);
            if is_load {
                let val = self.read_u32(at);
                self.set(rt, val);
                self.cpu.exclusive = true;
            } else {
                self.store_exclusive(at, rt, second, 4);
            }
            return Some(2);
        }
        match bits(b, 4, 4) {
            wide @ (0 | 1) if is_load => {
                let index = self.reg(b);
                let by = if wide == 0 {
                    self.read(base.wrapping_add(index), 1)
                } else {
                    self.read(base.wrapping_add(2 * index), 2)
                };
                self.cpu.regs[15] = pc.wrapping_add(4 + 2 * by);
                Some(4)
            }
            size @ (4 | 5) => {
                let width = size - 3;
                if is_load {
                    let val = self.read(base, width);
                    self.set(rt, val);
                    self.cpu.exclusive = true;
                } else {
                    self.store_exclusive(base, rt, b, width);
                }
                Some(2)
            }
            _ => None,
        }
    }

    fn store_exclusive(&mut self, at: u32, from: u32, result: u32, width: u32) {
        let allowed = std::mem::take(&mut self.cpu.exclusive);
        if allowed {
            self.write(at, self.reg(from), width);
        }
        self.set(result, u32::from(!allowed));
    }

    fn load_store_one(&mut self, pc: u32, a: u32, b: u32) -> Option<u32> {
        let (rn, rt) = (a & 15, b >> 12);
        let width = 1 << bits(a, 5, 2);
        let is_load = a & 1 << 4 != 0;
        let is_signed = a & 1 << 8 != 0;
        if width == 8 || (width == 4 || !is_load) && is_signed || !is_load && rn == 15 {
            return None;
        }
        let base = self.reg(rn);
        let mut after = None;
        let at = if rn == 15 {
            let here = pc.wrapping_add(4) & !3;
            let offset = b & 0xFFF;
            if a & 1 << 7 != 0 {
                here.wrapping_add(offset)
            } else {
                here.wrapping_sub(offset)
            }
        } else if a & 1 << 7 != 0 {
            base.wrapping_add(b & 0xFFF)
        } else if b & 1 << 11 != 0 {
            let offset = b & 0xFF;
            let moved = if b & 1 << 9 != 0 {
                base.wrapping_add(offset)
            } else {
                base.wrapping_sub(offset)
            };
            if b & 1 << 8 != 0 {
                after = Some(moved);
            }
            if b & 1 << 10 != 0 {
                moved
            } else {
                base
            }
        } else if b & 0x7C0 == 0 {
            base.wrapping_add(self.reg(b) << bits(b, 4, 2))
        } else {
            return None;
        };
        if is_load && rt == 15 && width < 4 {
            return Some(1); // PLD: a hint to fetch it early.
        }
        if !is_load {
            self.write(at, self.reg(rt), width);
            if let Some(after) = after {
                self.set(rn, after);
            }
            return Some(2);
        }
        let val = self.read(at, width);
        let val = if is_signed {
            signed(val, 8 * width) as u32
        } else {
            val
        };
        if let Some(after) = after {
            self.set(rn, after);
        }
        if rt == 15 {
            self.jump(val);
            return Some(5);
        }
        self.set(rt, val);
        Some(2)
    }

    /// Shifts by a register, wider numbers from narrower ones, and several small sums at once.
    fn on_registers(&mut self, a: u32, b: u32) -> Option<u32> {
        let (x, y) = (self.reg(a), self.reg(b));
        let rn = a & 15;
        let rd = bits(b, 8, 4);
        let op = bits(a, 4, 3);
        let result = if a & 0x80 == 0 && b & 0xF0 == 0 {
            let (val, carry) = shifted(x, bits(a, 5, 2), y & 0xFF, self.cpu.flag_c);
            if a & 1 << 4 != 0 {
                self.set_nz(val);
                self.cpu.flag_c = carry;
            }
            val
        } else if a & 0x80 == 0 && b & 0xC0 == 0x80 {
            let turned = y.rotate_right(8 * bits(b, 4, 2));
            let plus = if rn == 15 { 0 } else { x };
            let both = |low: u32, high: u32| {
                plus.wrapping_add(low) & 0xFFFF | (plus >> 16).wrapping_add(high) << 16
            };
            match op {
                0 => plus.wrapping_add(turned as i16 as u32),
                1 => plus.wrapping_add(turned & 0xFFFF),
                2 => both(turned as i8 as u32, (turned >> 16) as i8 as u32),
                3 => both(turned & 0xFF, turned >> 16 & 0xFF),
                4 => plus.wrapping_add(turned as i8 as u32),
                5 => plus.wrapping_add(turned & 0xFF),
                _ => return None,
            }
        } else if a & 0x80 != 0 && b & 0x80 == 0 {
            return self.small_sums(op, bits(b, 4, 3), x, y).map(|val| {
                self.set(rd, val);
                1
            });
        } else if a & 0x80 != 0 && b & 0xC0 == 0x80 {
            let kind = bits(b, 4, 2);
            match (op, kind) {
                (0, _) => {
                    // QADD, QDADD, QSUB and QDSUB
                    let (x, y) = (i64::from(x as i32), i64::from(y as i32));
                    let mut limit = |val: i64| {
                        let (kept, cut) = saturated(val, i64::from(i32::MIN), i64::from(i32::MAX));
                        self.cpu.saturated |= cut;
                        i64::from(kept as i32)
                    };
                    let x = if kind & 1 != 0 { limit(2 * x) } else { x };
                    limit(if kind & 2 != 0 { y - x } else { y + x }) as u32
                }
                (1, 0) => y.swap_bytes(),
                (1, 1) => y.swap_bytes().rotate_right(16),
                (1, 2) => y.reverse_bits(),
                (1, _) => (y as u16).swap_bytes() as i16 as u32,
                (2, 0) => {
                    let by_byte = |n: u32| (self.cpu.greater >> n & 1) * (0xFF << (8 * n));
                    let mask = (0..4).fold(0, |all, n| all | by_byte(n));
                    x & mask | y & !mask
                }
                (3, 0) => y.leading_zeros(),
                _ => return None,
            }
        } else {
            return None;
        };
        self.set(rd, result);
        Some(1)
    }

    /// Two sums of 16 bits or four of 8: plain, held at the limits, or halved.
    fn small_sums(&mut self, op: u32, kind: u32, x: u32, y: u32) -> Option<u32> {
        let unsigned = kind & 4 != 0;
        let (width, places): (u32, &[(u32, u32, bool)]) = match op {
            0 => (
                8,
                &[(0, 0, false), (1, 1, false), (2, 2, false), (3, 3, false)],
            ),
            4 => (8, &[(0, 0, true), (1, 1, true), (2, 2, true), (3, 3, true)]),
            1 => (16, &[(0, 0, false), (1, 1, false)]),
            5 => (16, &[(0, 0, true), (1, 1, true)]),
            // These cross: one half is added and the other subtracted.
            2 => (16, &[(0, 1, true), (1, 0, false)]),
            6 => (16, &[(0, 1, false), (1, 0, true)]),
            _ => return None,
        };
        let part = |val: u32, n: u32| {
            let raw = bits(val, n * width, width);
            if unsigned {
                raw as i32
            } else {
                signed(raw, width)
            }
        };
        let (mut result, mut greater) = (0, 0);
        for (n, (i, j, minus)) in places.iter().enumerate() {
            let n = n as u32;
            let (p, q) = (part(x, *i), part(y, *j));
            let whole = if *minus { p - q } else { p + q };
            let over = if unsigned && !minus {
                whole >> width != 0
            } else {
                whole >= 0
            };
            if over {
                greater |= if width == 8 { 1 << n } else { 3 << (2 * n) };
            }
            let kept = match kind & 3 {
                0 => whole,
                1 if unsigned => whole.clamp(0, (1 << width) - 1),
                1 => whole.clamp(-(1 << (width - 1)), (1 << (width - 1)) - 1),
                2 => whole >> 1,
                _ => return None,
            };
            result |= bits(kept as u32, 0, width) << (n * width);
        }
        if matches!(kind & 3, 0) {
            self.cpu.greater = greater;
        }
        Some(result)
    }

    fn multiply(&mut self, a: u32, b: u32) -> Option<u32> {
        let (n, m) = (self.reg(a), self.reg(b));
        let (ra, rd) = (b >> 12, bits(b, 8, 4));
        let (op, kind) = (bits(a, 4, 3), bits(b, 4, 4));
        let (sn, sm) = (i64::from(n as i32), i64::from(m as i32));
        // One or two products of halves, the second operand crossed or not.
        let pair = |cross: bool| {
            let low = i64::from(half(n, false)) * i64::from(half(m, cross));
            let high = i64::from(half(n, true)) * i64::from(half(m, !cross));
            (low, high)
        };
        if a & 0x80 != 0 {
            let (low, high) = (ra, rd);
            let sum = u64::from(self.reg(high)) << 32 | u64::from(self.reg(low));
            let whole = match (op, kind) {
                (0, 0) => (sn * sm) as u64,
                (2, 0) => u64::from(n) * u64::from(m),
                (1 | 3, 0xF) => {
                    // By zero gives zero.
                    let by = if op == 1 {
                        (n as i32)
                            .checked_div(m as i32)
                            .map_or(if m == 0 { 0 } else { n }, |q| q as u32)
                    } else {
                        n.checked_div(m).unwrap_or(0)
                    };
                    self.set(rd, by);
                    return Some(2 + (n.leading_zeros().abs_diff(m.leading_zeros()) / 4).min(10));
                }
                (4, 0) => sum.wrapping_add((sn * sm) as u64),
                (4, 8..=0xB) => {
                    let product = half(n, kind & 2 != 0) * half(m, kind & 1 != 0);
                    sum.wrapping_add(i64::from(product) as u64)
                }
                (4 | 5, 0xC | 0xD) => {
                    let (p, q) = pair(kind & 1 != 0);
                    let both = if op == 4 { p + q } else { p - q };
                    sum.wrapping_add(both as u64)
                }
                (6, 0) => sum.wrapping_add(u64::from(n) * u64::from(m)),
                (6, 6) => {
                    u64::from(n) * u64::from(m)
                        + u64::from(self.reg(high))
                        + u64::from(self.reg(low))
                }
                _ => return None,
            };
            self.set(low, whole as u32);
            self.set(high, (whole >> 32) as u32);
            return Some(3);
        }
        let plus = if ra == 15 { 0 } else { self.reg(ra) };
        let more = i64::from(plus as i32);
        // These say when the sum did not fit.
        let mut noted = |sum: i64| {
            self.cpu.saturated |= i64::from(sum as i32) != sum;
            sum as u32
        };
        let result = match (op, kind) {
            (0, 0) => n.wrapping_mul(m).wrapping_add(plus),
            (0, 1) => self.reg(ra).wrapping_sub(n.wrapping_mul(m)),
            (1, 0..=3) => {
                noted(i64::from(half(n, kind & 2 != 0)) * i64::from(half(m, kind & 1 != 0)) + more)
            }
            (2, 0 | 1) => {
                let (p, q) = pair(kind & 1 != 0);
                noted(p + q + more)
            }
            (3, 0 | 1) => noted(((sn * i64::from(half(m, kind & 1 != 0))) >> 16) + more),
            (4, 0 | 1) => {
                let (p, q) = pair(kind & 1 != 0);
                noted(p - q + more)
            }
            (5 | 6, 0 | 1) => {
                let round = if kind & 1 != 0 { 0x8000_0000 } else { 0 };
                let product = if op == 5 { sn * sm } else { -(sn * sm) };
                ((more << 32).wrapping_add(product).wrapping_add(round) >> 32) as u32
            }
            (7, 0) => (0..4).fold(plus, |sum, k| {
                sum.wrapping_add(bits(n, 8 * k, 8).abs_diff(bits(m, 8 * k, 8)))
            }),
            _ => return None,
        };
        self.set(rd, result);
        Some(1)
    }

    // ---- Floating point ----

    fn single(&self, n: u32) -> f32 {
        f32::from_bits(self.cpu.float[(n & 31) as usize])
    }

    fn set_single(&mut self, n: u32, val: f32) {
        // Whatever is no number is the same one here.
        let val = if val.is_nan() {
            0x7FC0_0000
        } else {
            val.to_bits()
        };
        self.cpu.float[(n & 31) as usize] = val;
    }

    fn floating_point(&mut self, pc: u32, a: u32, b: u32) -> Option<u32> {
        if !self.has_float() {
            return None;
        }
        if matches!(self.cpu.coprocessors >> 20 & 0xF, 0) {
            self.cpu.regs[15] = pc;
            self.stop("it calculates with floating point before it switched that on (CPACR)");
            return Some(1);
        }
        self.cpu.control |= 4;
        let double = b & 0x100 != 0;
        // Which register: for singles the lowest bit is on its own, for doubles the highest.
        let name = |four: u32, one: u32| {
            if double {
                (one << 4 | four) * 2
            } else {
                four << 1 | one
            }
        };
        let d = name(bits(b, 12, 4), bits(a, 6, 1));
        if a & 0xFFE0 == 0xEC40 {
            let m = name(b & 15, bits(b, 5, 1));
            for (k, reg) in [b >> 12, a & 15].into_iter().enumerate() {
                let at = (m as usize + k) & 31;
                if a & 1 << 4 != 0 {
                    self.set(reg, self.cpu.float[at]);
                } else {
                    self.cpu.float[at] = self.reg(reg);
                }
            }
            return Some(2);
        }
        if a & 0xFE00 == 0xEC00 {
            return self.load_store_float(pc, a, b, d);
        }
        if b & 0x10 != 0 {
            return self.move_float(a, b, double);
        }
        // A Cortex-M4 has only single precision.
        if double {
            return None;
        }
        let n = self.single(name(a & 15, bits(b, 7, 1)));
        let m_at = name(b & 15, bits(b, 5, 1));
        let m = self.single(m_at);
        let was = self.single(d);
        let minus = b & 0x40 != 0;
        let result = match (bits(a, 7, 1), bits(a, 4, 2)) {
            (0, 0) => was + if minus { -(n * m) } else { n * m },
            (0, 1) => -was + if minus { -(n * m) } else { n * m },
            (0, 2) => {
                if minus {
                    -(n * m)
                } else {
                    n * m
                }
            }
            (0, _) => {
                if minus {
                    n - m
                } else {
                    n + m
                }
            }
            (_, 0) if !minus => {
                self.set_single(d, n / m);
                return Some(14);
            }
            (_, 1) => (if minus { -n } else { n }).mul_add(m, -was),
            (_, 2) => (if minus { -n } else { n }).mul_add(m, was),
            (_, 3) if !minus => {
                // A constant: a sign, three bits of exponent and four of fraction.
                let imm = (a & 15) << 4 | b & 15;
                let exponent = if imm & 0x40 != 0 { 0x7C } else { 0x80 } | bits(imm, 4, 2);
                f32::from_bits(bits(imm, 7, 1) << 31 | exponent << 23 | (imm & 15) << 19)
            }
            (_, 3) => return self.one_float(a, b, d, m_at),
            _ => return None,
        };
        self.set_single(d, result);
        Some(if a & 0x80 != 0 || a & 0x20 == 0 { 3 } else { 1 })
    }

    fn load_store_float(&mut self, pc: u32, a: u32, b: u32, d: u32) -> Option<u32> {
        let rn = a & 15;
        let base = if rn == 15 {
            pc.wrapping_add(4) & !3
        } else {
            self.reg(rn)
        };
        let is_load = a & 1 << 4 != 0;
        let (before, up, back) = (a & 1 << 8 != 0, a & 1 << 7 != 0, a & 1 << 5 != 0);
        let double = b & 0x100 != 0;
        let words = b & 0xFF;
        let far = if up {
            base.wrapping_add(4 * words)
        } else {
            base.wrapping_sub(4 * words)
        };
        let (at, count) = if before && !back {
            (far, if double { 2 } else { 1 })
        } else if before == up {
            return None;
        } else {
            (if up { base } else { far }, words & !u32::from(double))
        };
        for k in 0..count {
            let (at, reg) = (at.wrapping_add(4 * k), ((d + k) & 31) as usize);
            if is_load {
                self.cpu.float[reg] = self.read_u32(at);
            } else {
                self.write_u32(at, self.cpu.float[reg]);
            }
        }
        if back {
            self.set(rn, far);
        }
        Some(1 + count)
    }

    /// Between a register of the processor and one for floating point.
    fn move_float(&mut self, a: u32, b: u32, double: bool) -> Option<u32> {
        let to_core = a & 1 << 4 != 0;
        let rt = b >> 12;
        if a & 0xFFEF == 0xEEE1 {
            if to_core && rt == 15 {
                self.set_flags(self.cpu.fpscr);
            } else if to_core {
                self.set(rt, self.cpu.fpscr);
            } else {
                self.cpu.fpscr = self.reg(rt);
            }
            return Some(1);
        }
        let n = if double {
            (bits(b, 7, 1) << 4 | a & 15) * 2 + bits(a, 5, 1)
        } else {
            (a & 15) << 1 | bits(b, 7, 1)
        } as usize;
        if a & 0xFFC0 != 0xEE00 || !double && a & 0x20 != 0 {
            return None;
        }
        if to_core {
            self.set(rt, self.cpu.float[n & 31]);
        } else {
            self.cpu.float[n & 31] = self.reg(rt);
        }
        Some(1)
    }

    /// Operations on one number: signs, roots, comparisons and conversions.
    fn one_float(&mut self, a: u32, b: u32, d: u32, m_at: u32) -> Option<u32> {
        let m = self.single(m_at);
        let raw = self.cpu.float[m_at as usize];
        let upper = b & 0x80 != 0;
        match (a & 15, upper) {
            // These only touch the sign, of anything.
            (0, false) => self.cpu.float[d as usize] = raw,
            (0, true) => self.cpu.float[d as usize] = raw & 0x7FFF_FFFF,
            (1, false) => self.cpu.float[d as usize] = raw ^ 0x8000_0000,
            (1, true) => {
                self.set_single(d, m.sqrt());
                return Some(14);
            }
            (4 | 5, _) => {
                let with = if a & 1 == 0 { m } else { 0.0 };
                let flags = match self.single(d).partial_cmp(&with) {
                    Some(std::cmp::Ordering::Less) => 8,
                    Some(std::cmp::Ordering::Equal) => 6,
                    Some(std::cmp::Ordering::Greater) => 2,
                    None => 3,
                };
                self.cpu.fpscr = self.cpu.fpscr & 0x0FFF_FFFF | flags << 28;
            }
            (8, false) => self.set_single(d, raw as f32),
            (8, true) => self.set_single(d, raw as i32 as f32),
            (op @ (0xC | 0xD), toward_zero) => {
                let whole = if toward_zero {
                    m.trunc()
                } else {
                    match self.cpu.fpscr >> 22 & 3 {
                        0 => m.round_ties_even(),
                        1 => m.ceil(),
                        2 => m.floor(),
                        _ => m.trunc(),
                    }
                };
                let val = if op == 0xC {
                    whole as u32
                } else {
                    whole as i32 as u32
                };
                self.cpu.float[d as usize] = val;
            }
            // Numbers with so many binary places, which are kept where the result goes.
            (op @ (0xA | 0xB | 0xE | 0xF), wide) => {
                let size = if wide { 32 } else { 16 };
                let places = size - ((b & 15) << 1 | bits(b, 5, 1)).min(size);
                let scale = f64::from(places).exp2();
                let was = self.cpu.float[d as usize];
                if op < 0xE {
                    let whole = if op == 0xA {
                        f64::from(signed(was, size))
                    } else {
                        f64::from(bits(was, 0, size))
                    };
                    self.set_single(d, (whole / scale) as f32);
                } else {
                    let whole = (f64::from(f32::from_bits(was)) * scale).trunc();
                    self.cpu.float[d as usize] = match (op, wide) {
                        (0xE, true) => whole as i32 as u32,
                        (0xE, false) => whole as i16 as u32,
                        (_, true) => whole as u32,
                        (_, false) => u32::from(whole as u16),
                    };
                }
            }
            _ => return None,
        }
        Some(1)
    }
}
