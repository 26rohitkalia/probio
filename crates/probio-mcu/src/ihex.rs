//! Standard Intel HEX (`.hex`) parser with full record-checksum verification for AVR16,
//! ARM Cortex-M (32-bit extended linear addressing), and RISC-V RV32 images, plus encoders.

#![allow(clippy::cast_possible_truncation)]

use std::fmt::Write as _;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum IHexError {
    #[error("line {line}: missing leading `:` in Intel HEX record")]
    MissingColon { line: usize },
    #[error("line {line}: invalid hex byte `{snippet}`")]
    InvalidHex { line: usize, snippet: String },
    #[error("line {line}: record truncated (expected {expected} bytes, got {actual})")]
    Truncated {
        line: usize,
        expected: usize,
        actual: usize,
    },
    #[error(
        "line {line}: Intel HEX checksum mismatch (computed 0x{computed:02X}, file 0x{file:02X})"
    )]
    ChecksumMismatch { line: usize, computed: u8, file: u8 },
    #[error("firmware image exceeds flash capacity ({addr} >= {max_bytes})")]
    OutOfFlash { addr: usize, max_bytes: usize },
}

#[derive(Debug, Clone)]
struct HexChunk {
    addr: u32,
    data: Vec<u8>,
}

fn parse_ihex_chunks(hex_text: &str) -> Result<Vec<HexChunk>, IHexError> {
    let mut chunks = Vec::new();
    let mut base_addr = 0_u32;

    for (idx, raw_line) in hex_text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let body = line
            .strip_prefix(':')
            .ok_or(IHexError::MissingColon { line: line_no })?;
        if body.len() < 10 || body.len() % 2 != 0 {
            return Err(IHexError::Truncated {
                line: line_no,
                expected: 5,
                actual: body.len() / 2,
            });
        }
        let mut raw = Vec::with_capacity(body.len() / 2);
        for chunk in body.as_bytes().chunks_exact(2) {
            let s = std::str::from_utf8(chunk).unwrap_or("??");
            let b = u8::from_str_radix(s, 16).map_err(|_| IHexError::InvalidHex {
                line: line_no,
                snippet: s.to_string(),
            })?;
            raw.push(b);
        }
        let count = usize::from(raw[0]);
        let expected_len = count + 5;
        if raw.len() != expected_len {
            return Err(IHexError::Truncated {
                line: line_no,
                expected: expected_len,
                actual: raw.len(),
            });
        }
        let sum: u8 = raw[..raw.len() - 1]
            .iter()
            .fold(0_u8, |acc, &b| acc.wrapping_add(b));
        let computed = (!sum).wrapping_add(1);
        let file_ck = raw[raw.len() - 1];
        if computed != file_ck {
            return Err(IHexError::ChecksumMismatch {
                line: line_no,
                computed,
                file: file_ck,
            });
        }
        let offset = (u32::from(raw[1]) << 8) | u32::from(raw[2]);
        let rec_type = raw[3];
        let data = &raw[4..4 + count];

        match rec_type {
            0x00 if !data.is_empty() => {
                chunks.push(HexChunk {
                    addr: base_addr.wrapping_add(offset),
                    data: data.to_vec(),
                });
            }
            0x01 => break,
            0x02 if data.len() == 2 => {
                base_addr = ((u32::from(data[0]) << 8) | u32::from(data[1])) << 4;
            }
            0x04 if data.len() == 2 => {
                base_addr = ((u32::from(data[0]) << 8) | u32::from(data[1])) << 16;
            }
            _ => {}
        }
    }
    Ok(chunks)
}

/// Parse an Intel HEX string into `(base_addr, bytes)` suitable for 32-bit MCUs
/// (ARM Cortex-M0 at `0x0800_0000`/`0x1000_0000` or RISC-V at `0x0000_0000`/`0x8000_0000`).
pub fn parse_ihex_to_bytes(hex_text: &str, max_bytes: usize) -> Result<(u32, Vec<u8>), IHexError> {
    let chunks = parse_ihex_chunks(hex_text)?;
    let Some(min_addr) = chunks.iter().map(|c| c.addr).min() else {
        return Ok((0, Vec::new()));
    };
    // Align base down to 64 KiB boundary when above 0x10000 (standard STM32/RP2040 Flash base)
    let base_addr = if min_addr >= 0x0001_0000 {
        min_addr & !0xFFFF
    } else {
        0
    };
    let mut highest = 0_usize;
    for c in &chunks {
        let rel = c.addr.saturating_sub(base_addr) as usize;
        let end = rel.saturating_add(c.data.len());
        if end > max_bytes {
            return Err(IHexError::OutOfFlash {
                addr: end,
                max_bytes,
            });
        }
        highest = highest.max(end);
    }
    let mut out = vec![0xFF_u8; highest.max(4)];
    for c in chunks {
        let rel = c.addr.saturating_sub(base_addr) as usize;
        out[rel..rel + c.data.len()].copy_from_slice(&c.data);
    }
    Ok((base_addr, out))
}

/// Parse an Intel HEX string into little-endian 16-bit AVR flash instruction words (`max_words`).
pub fn parse_ihex_to_avr_flash(hex_text: &str, max_words: usize) -> Result<Vec<u16>, IHexError> {
    let max_bytes = max_words * 2;
    let chunks = parse_ihex_chunks(hex_text)?;
    let mut bytes = vec![0xFF_u8; max_bytes];
    let mut highest_written = 0_usize;

    for c in chunks {
        for (i, &b) in c.data.iter().enumerate() {
            let addr = (c.addr as usize).saturating_add(i);
            if addr >= max_bytes {
                return Err(IHexError::OutOfFlash { addr, max_bytes });
            }
            bytes[addr] = b;
            highest_written = highest_written.max(addr + 1);
        }
    }

    let words_used = highest_written.div_ceil(2).max(1).min(max_words);
    let mut flash = vec![0x0000_u16; max_words];
    for i in 0..words_used {
        let lo = u16::from(bytes[i * 2]);
        let hi = u16::from(bytes[i * 2 + 1]);
        flash[i] = lo | (hi << 8);
    }
    Ok(flash)
}

/// Encode raw bytes starting at `base_addr` into a valid standard Intel HEX string
/// (automatically emitting `0x04` Extended Linear Address records for 32-bit addresses).
#[must_use]
pub fn encode_bytes_to_ihex(base_addr: u32, bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut cur_upper: Option<u16> = None;

    for (chunk_idx, chunk) in bytes.chunks(16).enumerate() {
        let full_addr = base_addr.wrapping_add((chunk_idx * 16) as u32);
        let upper = (full_addr >> 16) as u16;
        if cur_upper != Some(upper) && (upper != 0 || cur_upper.is_some()) {
            let hi = (upper >> 8) as u8;
            let lo = (upper & 0xFF) as u8;
            let sum = 2_u8.wrapping_add(4).wrapping_add(hi).wrapping_add(lo);
            let ck = (!sum).wrapping_add(1);
            let _ = writeln!(out, ":02000004{hi:02X}{lo:02X}{ck:02X}");
            cur_upper = Some(upper);
        }
        let len = u8::try_from(chunk.len()).unwrap_or(16);
        let addr_hi = ((full_addr >> 8) & 0xFF) as u8;
        let addr_lo = (full_addr & 0xFF) as u8;
        let mut sum = len.wrapping_add(addr_hi).wrapping_add(addr_lo);
        let _ = write!(out, ":{len:02X}{addr_hi:02X}{addr_lo:02X}00");
        for &b in chunk {
            sum = sum.wrapping_add(b);
            let _ = write!(out, "{b:02X}");
        }
        let ck = (!sum).wrapping_add(1);
        let _ = writeln!(out, "{ck:02X}");
    }
    out.push_str(":00000001FF\n");
    out
}

/// Encode 16-bit AVR instruction words (little-endian) into a valid standard Intel HEX string.
#[must_use]
pub fn encode_avr_words_to_ihex(words: &[u16]) -> String {
    let mut bytes = Vec::with_capacity(words.len() * 2);
    for &w in words {
        bytes.push((w & 0xFF) as u8);
        bytes.push(((w >> 8) & 0xFF) as u8);
    }
    encode_bytes_to_ihex(0, &bytes)
}
