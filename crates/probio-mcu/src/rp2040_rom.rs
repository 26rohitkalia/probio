//! The boot ROM of an RP2040, as programs use it: tables of functions to copy memory, count bits,
//! calculate and write the flash. The functions are done here, not the code of the real ROM.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_lossless
)]

use std::sync::OnceLock;

/// What a function of the ROM does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RomCall {
    Lookup,
    CountOnes,
    Reverse,
    LeadingZeros,
    TrailingZeros,
    Fill,
    Copy,
    Erase,
    Program,
    /// Prepares the flash for something, which needs nothing here.
    Nothing,
    IntoLoader,
    /// Where the second processor waits for something to do.
    Park,
    /// By its offset in the tables of calculations.
    Single(u32),
    Double(u32),
}

const NAMED: [(&[u8; 2], RomCall); 17] = [
    (b"P3", RomCall::CountOnes),
    (b"R3", RomCall::Reverse),
    (b"L3", RomCall::LeadingZeros),
    (b"T3", RomCall::TrailingZeros),
    (b"MS", RomCall::Fill),
    (b"S4", RomCall::Fill),
    (b"MC", RomCall::Copy),
    (b"C4", RomCall::Copy),
    (b"RE", RomCall::Erase),
    (b"RP", RomCall::Program),
    (b"IF", RomCall::Nothing),
    (b"EX", RomCall::Nothing),
    (b"FC", RomCall::Nothing),
    (b"CX", RomCall::Nothing),
    (b"UB", RomCall::IntoLoader),
    (b"WV", RomCall::Park),
    (b"_L", RomCall::Lookup),
];

/// Where the functions are, four bytes each: the named ones, then two tables of 32.
const CALLS: u32 = 0x200;
pub(crate) const PARKED: u32 = CALLS + 4 * 15;
const TABLE: u32 = 32;
const FUNCTIONS: usize = 0x40;
const DATA: usize = 0xB0;
const SINGLE: usize = 0xC4;
const DOUBLE: usize = 0x148;
pub(crate) const SIZE: u32 = 0x4000;

fn build() -> Vec<u8> {
    let mut rom = vec![0; SIZE as usize];
    let mut put = |at: usize, bytes: &[u8]| rom[at..at + bytes.len()].copy_from_slice(bytes);
    let half = |v: usize| (v as u16).to_le_bytes();
    let entry = |n: usize| CALLS as usize + 4 * n + 1;
    // Its version is 3, that of the chips sold today.
    put(0x10, b"Mu\x01\x03");
    put(0x14, &half(FUNCTIONS));
    put(0x16, &half(DATA));
    put(0x18, &half(entry(NAMED.len() - 1)));
    for (n, (name, _)) in NAMED.iter().enumerate() {
        put(FUNCTIONS + 4 * n, *name);
        put(FUNCTIONS + 4 * n + 2, &half(entry(n)));
    }
    for (n, (name, at)) in [(b"SF", SINGLE), (b"SD", DOUBLE)].iter().enumerate() {
        put(DATA + 4 * n, *name);
        put(DATA + 4 * n + 2, &half(*at));
        // How many entries the table has.
        put(at - 2, &half(TABLE as usize));
        for k in 0..TABLE as usize {
            let call = entry(NAMED.len() + n * TABLE as usize + k);
            put(at + 4 * k, &(call as u32).to_le_bytes());
        }
    }
    rom
}

pub(crate) fn bytes() -> &'static [u8] {
    static ROM: OnceLock<Vec<u8>> = OnceLock::new();
    ROM.get_or_init(build)
}

/// The function that begins at `pc`.
pub(crate) fn call_at(pc: u32) -> Option<RomCall> {
    let at = pc.checked_sub(CALLS).filter(|at| at % 4 == 0)? / 4;
    let named = NAMED.len() as u32;
    if let Some((_, call)) = NAMED.get(at as usize) {
        return Some(*call);
    }
    let k = at - named;
    match k / TABLE {
        0 => Some(RomCall::Single(4 * (k % TABLE))),
        1 => Some(RomCall::Double(4 * (k % TABLE))),
        _ => None,
    }
}

/// What a calculation leaves in the first registers, and as the flags of a comparison.
pub(crate) enum Result {
    Word(u32),
    Two([u32; 2]),
    Four([u32; 4]),
    Order(std::cmp::Ordering),
}

fn split(v: u64) -> [u32; 2] {
    [v as u32, (v >> 32) as u32]
}

fn join(low: u32, high: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

/// Numbers too small for the usual form are 0 to it.
fn single(bits: u32) -> f32 {
    let v = f32::from_bits(bits);
    if v.is_subnormal() {
        0.0_f32.copysign(v)
    } else {
        v
    }
}

fn double(low: u32, high: u32) -> f64 {
    let v = f64::from_bits(join(low, high));
    if v.is_subnormal() {
        0.0_f64.copysign(v)
    } else {
        v
    }
}

fn scale(bits: u32) -> f64 {
    2_f64.powi(bits as i32)
}

/// `v` as a whole number, in the ways the tables share. They all round down.
fn whole(offset: u32, v: f64, bits: u32) -> Option<Result> {
    let fixed = (v * scale(bits)).floor();
    let plain = v.floor();
    Some(match offset {
        0x1C => Result::Word(plain as i32 as u32),
        0x20 => Result::Word(fixed as i32 as u32),
        0x24 => Result::Word(plain as u32),
        0x28 => Result::Word(fixed as u32),
        0x6C => Result::Two(split(plain as i64 as u64)),
        0x70 => Result::Two(split(fixed as i64 as u64)),
        0x74 => Result::Two(split(plain as u64)),
        0x78 => Result::Two(split(fixed as u64)),
        _ => return None,
    })
}

pub(crate) fn single_call(offset: u32, r: [u32; 4]) -> Result {
    let (a, b) = (single(r[0]), single(r[1]));
    if let Some(result) = whole(offset, a.into(), r[1]) {
        return result;
    }
    let long = join(r[0], r[1]);
    // From a whole number it rounds once, so not by way of an f64 where that would round first.
    let v = match offset {
        0x00 => a + b,
        0x04 => a - b,
        0x08 => a * b,
        0x0C => a / b,
        0x10 | 0x54 => {
            let order = a.partial_cmp(&b).map_or(1, |o| o as i32);
            return Result::Word(order as u32);
        }
        0x14 => return Result::Order(a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Greater)),
        0x18 => a.sqrt(),
        0x2C => r[0] as i32 as f32,
        0x30 => (f64::from(r[0] as i32) / scale(r[1])) as f32,
        0x34 => r[0] as f32,
        0x38 => (f64::from(r[0]) / scale(r[1])) as f32,
        0x3C => f64::from(a).cos() as f32,
        0x40 | 0x48 => {
            let (sin, cos) = f64::from(a).sin_cos();
            return Result::Two([(sin as f32).to_bits(), (cos as f32).to_bits()]);
        }
        0x44 => f64::from(a).tan() as f32,
        0x4C => f64::from(a).exp() as f32,
        0x50 => f64::from(a).ln() as f32,
        0x58 => f64::from(a).atan2(b.into()) as f32,
        0x5C => long as i64 as f32,
        0x60 => long as i64 as f32 / scale(r[2]) as f32,
        0x64 => long as f32,
        0x68 => long as f32 / scale(r[2]) as f32,
        _ => return Result::Two(split(f64::from(a).to_bits())),
    };
    Result::Word(v.to_bits())
}

pub(crate) fn double_call(offset: u32, r: [u32; 4]) -> Result {
    let (a, b) = (double(r[0], r[1]), double(r[2], r[3]));
    if let Some(result) = whole(offset, a, r[2]) {
        return result;
    }
    let long = join(r[0], r[1]);
    let v = match offset {
        0x00 => a + b,
        0x04 => a - b,
        0x08 => a * b,
        0x0C => a / b,
        0x10 | 0x54 => {
            let order = a.partial_cmp(&b).map_or(1, |o| o as i32);
            return Result::Word(order as u32);
        }
        0x14 => return Result::Order(a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Greater)),
        0x18 => a.sqrt(),
        0x2C => f64::from(r[0] as i32),
        0x30 => f64::from(r[0] as i32) / scale(r[1]),
        0x34 => f64::from(r[0]),
        0x38 => f64::from(r[0]) / scale(r[1]),
        0x3C => a.cos(),
        0x40 | 0x48 => {
            let (sin, cos) = a.sin_cos();
            let (sin, cos) = (split(sin.to_bits()), split(cos.to_bits()));
            return Result::Four([sin[0], sin[1], cos[0], cos[1]]);
        }
        0x44 => a.tan(),
        0x4C => a.exp(),
        0x50 => a.ln(),
        0x58 => a.atan2(b),
        0x5C => long as i64 as f64,
        0x60 => long as i64 as f64 / scale(r[2]),
        0x64 => long as f64,
        0x68 => long as f64 / scale(r[2]),
        _ => return Result::Word((a as f32).to_bits()),
    };
    Result::Two(split(v.to_bits()))
}

/// About how many cycles a calculation takes.
pub(crate) const fn cost(offset: u32) -> u32 {
    match offset {
        0x3C..=0x50 | 0x58 => 500,
        0x18 | 0x0C => 80,
        _ => 50,
    }
}
