//! Pure-Rust 32-bit multi-architecture ELF (`.elf`) firmware loader & symbol extractor.
//!
//! Supports unmodified `avr-gcc` (`EM_AVR = 83`), `arm-none-eabi-gcc` / Rust `thumbv6m`
//! (`EM_ARM = 40`), and `riscv32-unknown-elf-gcc` / Rust `riscv32imac` (`EM_RISCV = 243`)
//! `.elf` binaries directly alongside `.hex` files, extracting both Flash machine code
//! (`PT_LOAD` segments) and `.symtab` function symbols for live PC symbol resolution.

#![allow(clippy::cast_possible_truncation)]

use serde::{Deserialize, Serialize};
use thiserror::Error;

const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELFCLASS32: u8 = 1;
const ELFDATA2LSB: u8 = 1;
pub const EM_ARM: u16 = 40;
pub const EM_AVR: u16 = 83;
pub const EM_RISCV: u16 = 243;
const PT_LOAD: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const STT_NOTYPE: u8 = 0;
const STT_FUNC: u8 = 2;
/// Sections of symbols that are nowhere, or plain numbers and not addresses.
const SHN_UNDEF: u16 = 0;
const SHN_ABS: u16 = 0xFFF1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ElfArch {
    Avr,
    ArmThumb,
    RiscV32,
}

#[derive(Debug, Error)]
pub enum ElfError {
    #[error("file is too short to be a valid ELF32 image")]
    TooShort,
    #[error("invalid ELF magic bytes (expected 0x7F 'E' 'L' 'F')")]
    InvalidMagic,
    #[error("unsupported ELF class/endianness (expected 32-bit little-endian ELF32)")]
    UnsupportedFormat,
    #[error("unsupported ELF machine `{0}` (expected EM_AVR=83, EM_ARM=40, or EM_RISCV=243)")]
    WrongMachine(u16),
    #[error("no loadable Flash program segments found in ELF image")]
    NoFlashSegments,
    #[error("the program needs {needed} bytes of flash, and this chip has {max_bytes}")]
    TooLarge { needed: usize, max_bytes: usize },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElfSymbol {
    pub name: String,
    /// Flash halfword address (`(byte_addr & !1) / 2`) — uniform for AVR, ARM Thumb, and RV32IMAC.
    pub word_addr: u32,
    /// Symbol size in bytes.
    pub size_bytes: u32,
    pub is_func: bool,
}

#[derive(Debug, Clone)]
pub struct LoadedAvrElf {
    pub flash_words: Vec<u16>,
    pub symbols: Vec<ElfSymbol>,
}

#[derive(Debug, Clone)]
pub struct LoadedMcuElf {
    pub arch: ElfArch,
    pub base_addr: u32,
    pub entry_point: u32,
    pub image_bytes: Vec<u8>,
    pub symbols: Vec<ElfSymbol>,
}

fn rd_u16(b: &[u8], off: usize) -> Result<u16, ElfError> {
    let slice = b.get(off..off + 2).ok_or(ElfError::TooShort)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn rd_u32(b: &[u8], off: usize) -> Result<u32, ElfError> {
    let slice = b.get(off..off + 4).ok_or(ElfError::TooShort)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parse any supported 32-bit little-endian MCU ELF (`EM_AVR`, `EM_ARM`, `EM_RISCV`)
/// into Flash image bytes + base address + sorted `.symtab` function symbols.
pub fn parse_mcu_elf(bytes: &[u8], max_bytes: usize) -> Result<LoadedMcuElf, ElfError> {
    if bytes.len() < 52 {
        return Err(ElfError::TooShort);
    }
    if bytes[0..4] != ELF_MAGIC {
        return Err(ElfError::InvalidMagic);
    }
    if bytes[4] != ELFCLASS32 || bytes[5] != ELFDATA2LSB {
        return Err(ElfError::UnsupportedFormat);
    }
    let machine = rd_u16(bytes, 18)?;
    let arch = match machine {
        EM_AVR => ElfArch::Avr,
        EM_ARM => ElfArch::ArmThumb,
        EM_RISCV => ElfArch::RiscV32,
        other => return Err(ElfError::WrongMachine(other)),
    };

    let entry_point = rd_u32(bytes, 24)?;
    let phoff = rd_u32(bytes, 28)? as usize;
    let shoff = rd_u32(bytes, 32)? as usize;
    let phentsize = usize::from(rd_u16(bytes, 42)?);
    let phnum = usize::from(rd_u16(bytes, 44)?);
    let shentsize = usize::from(rd_u16(bytes, 46)?);
    let shnum = usize::from(rd_u16(bytes, 48)?);

    // Collect candidate Flash PT_LOAD segments.
    let mut segs: Vec<(u32, &[u8])> = Vec::new();
    for i in 0..phnum {
        let base = phoff.saturating_add(i.saturating_mul(phentsize));
        if phentsize < 32 || base + 32 > bytes.len() {
            continue;
        }
        let p_type = rd_u32(bytes, base)?;
        let p_offset = rd_u32(bytes, base + 4)? as usize;
        let p_vaddr = rd_u32(bytes, base + 8)?;
        let p_paddr = rd_u32(bytes, base + 12)?;
        let p_filesz = rd_u32(bytes, base + 16)? as usize;
        if p_type != PT_LOAD || p_filesz == 0 {
            continue;
        }
        let load_addr = if p_paddr != 0 || p_vaddr == 0 {
            p_paddr
        } else {
            p_vaddr
        };
        if arch == ElfArch::Avr && load_addr >= 0x0080_0000 {
            // AVR SRAM (0x0080_0000) and EEPROM (0x0081_0000) are not Flash
            continue;
        }
        let Some(src) = bytes.get(p_offset..p_offset.saturating_add(p_filesz)) else {
            continue;
        };
        segs.push((load_addr, src));
    }

    // For ARM/RISC-V, if both Flash (< 0x2000_0000 or >= 0x8000_0000) and SRAM (0x2000_0000..0x3000_0000)
    // PT_LOAD segments exist, prioritize Flash segments unless only SRAM segments are present.
    if arch != ElfArch::Avr {
        let has_non_sram = segs
            .iter()
            .any(|(addr, _)| !(*addr >= 0x2000_0000 && *addr < 0x3000_0000));
        if has_non_sram {
            segs.retain(|(addr, _)| !(*addr >= 0x2000_0000 && *addr < 0x3000_0000));
        }
    }

    let Some(min_addr) = segs.iter().map(|(a, _)| *a).min() else {
        return Err(ElfError::NoFlashSegments);
    };
    let base_addr = match arch {
        ElfArch::Avr => 0,
        ElfArch::ArmThumb | ElfArch::RiscV32 => {
            if min_addr >= 0x0001_0000 {
                min_addr & !0xFFFF
            } else {
                0
            }
        }
    };

    let mut max_written = 0_usize;
    for &(addr, src) in &segs {
        let rel = addr.saturating_sub(base_addr) as usize;
        let end = rel.saturating_add(src.len());
        max_written = max_written.max(end);
    }
    if max_written == 0 {
        return Err(ElfError::NoFlashSegments);
    }
    if max_written > max_bytes {
        return Err(ElfError::TooLarge {
            needed: max_written,
            max_bytes,
        });
    }

    let mut image_bytes = vec![0xFF_u8; max_written];
    for (addr, src) in segs {
        let rel = addr.saturating_sub(base_addr) as usize;
        for (k, &byte) in src.iter().enumerate() {
            let dst = rel + k;
            if dst < image_bytes.len() {
                image_bytes[dst] = byte;
            }
        }
    }

    // Parse optional `.symtab` + `.strtab` for live PC -> C/Rust function name resolution.
    let mut symbols = Vec::new();
    if shoff > 0 && shentsize >= 40 && shnum > 0 {
        for i in 0..shnum {
            let sbase = shoff.saturating_add(i.saturating_mul(shentsize));
            if sbase + 40 > bytes.len() {
                continue;
            }
            let sh_type = rd_u32(bytes, sbase + 4)?;
            if sh_type != SHT_SYMTAB {
                continue;
            }
            let sym_off = rd_u32(bytes, sbase + 16)? as usize;
            let sym_size = rd_u32(bytes, sbase + 20)? as usize;
            let str_idx = rd_u32(bytes, sbase + 24)? as usize;
            let entsize = (rd_u32(bytes, sbase + 36)? as usize).max(16);

            let str_base = shoff.saturating_add(str_idx.saturating_mul(shentsize));
            if str_idx >= shnum || str_base + 40 > bytes.len() {
                continue;
            }
            let str_off = rd_u32(bytes, str_base + 16)? as usize;
            let str_size = rd_u32(bytes, str_base + 20)? as usize;
            let Some(strtab) = bytes.get(str_off..str_off.saturating_add(str_size)) else {
                continue;
            };

            let count = sym_size / entsize;
            for j in 0..count {
                let eb = sym_off + j * entsize;
                if eb + 16 > bytes.len() {
                    break;
                }
                let st_name = rd_u32(bytes, eb)? as usize;
                let st_value = rd_u32(bytes, eb + 4)?;
                let st_size = rd_u32(bytes, eb + 8)?;
                let st_info = bytes[eb + 12];
                let st_type = st_info & 0x0F;
                let section = rd_u16(bytes, eb + 14)?;
                if st_name == 0
                    || !matches!(st_type, STT_NOTYPE | STT_FUNC)
                    || matches!(section, SHN_UNDEF | SHN_ABS)
                {
                    continue;
                }
                if arch == ElfArch::Avr && st_value >= 0x0080_0000 {
                    continue;
                }
                if let Some(tail) = strtab.get(st_name..) {
                    let end = tail.iter().position(|&c| c == 0).unwrap_or(tail.len());
                    if let Ok(name) = std::str::from_utf8(&tail[..end]) {
                        if !name.is_empty() && !name.starts_with('$') {
                            let aligned_addr = st_value & !1;
                            symbols.push(ElfSymbol {
                                name: name.to_string(),
                                word_addr: aligned_addr / 2,
                                size_bytes: st_size,
                                is_func: st_type == STT_FUNC,
                            });
                        }
                    }
                }
            }
        }
    }
    symbols.sort_by_key(|s| (s.word_addr, !s.is_func));
    symbols.dedup_by(|a, b| a.word_addr == b.word_addr && a.name == b.name);

    Ok(LoadedMcuElf {
        arch,
        base_addr,
        entry_point,
        image_bytes,
        symbols,
    })
}

/// Parse a 32-bit little-endian AVR ELF image into Flash words + sorted function symbols.
pub fn parse_avr_elf(bytes: &[u8], max_words: usize) -> Result<LoadedAvrElf, ElfError> {
    let loaded = parse_mcu_elf(bytes, max_words * 2)?;
    if loaded.arch != ElfArch::Avr {
        let m = match loaded.arch {
            ElfArch::ArmThumb => EM_ARM,
            ElfArch::RiscV32 => EM_RISCV,
            ElfArch::Avr => EM_AVR,
        };
        return Err(ElfError::WrongMachine(m));
    }
    let word_count = loaded.image_bytes.len().div_ceil(2).max(1);
    let mut flash_words = Vec::with_capacity(word_count);
    for w in 0..word_count {
        let lo = loaded.image_bytes.get(w * 2).copied().unwrap_or(0xFF);
        let hi = loaded.image_bytes.get(w * 2 + 1).copied().unwrap_or(0xFF);
        flash_words.push(u16::from_le_bytes([lo, hi]));
    }
    Ok(LoadedAvrElf {
        flash_words,
        symbols: loaded.symbols,
    })
}

/// The function that the program is in at a halfword address, and how far into it. Labels in
/// assembly have no length: one counts up to the next, where no function does.
#[must_use]
pub fn resolve_symbol_for_pc(symbols: &[ElfSymbol], pc_word: u32) -> Option<String> {
    let end = |s: &ElfSymbol| s.word_addr.saturating_add(s.size_bytes.div_ceil(2));
    let before = &symbols[..symbols.partition_point(|s| s.word_addr <= pc_word)];
    let inside = before
        .iter()
        .rev()
        .find(|s| s.is_func && s.size_bytes > 0 && pc_word < end(s));
    let best = inside.or_else(|| {
        let nearest = before.iter().rev().find(|s| s.size_bytes == 0)?;
        // What comes after a function that has ended is not part of the label before it.
        let ended = |s: &ElfSymbol| s.size_bytes > 0 && s.word_addr > nearest.word_addr;
        (!before.iter().rev().any(ended)).then_some(nearest)
    });
    best.map(|s| {
        let delta = pc_word.saturating_sub(s.word_addr);
        if delta == 0 {
            s.name.clone()
        } else {
            format!("{}+0x{:x}", s.name, delta * 2)
        }
    })
}

/// Build a minimal valid ELF32 binary in memory for any supported machine (`EM_AVR`, `EM_ARM`, `EM_RISCV`).
#[cfg(test)]
pub(crate) fn build_test_elf(
    machine: u16,
    base_addr: u32,
    code: &[u8],
    func_name: &str,
    func_addr: u32,
) -> Vec<u8> {
    let phoff: u32 = 52;
    let code_off: u32 = phoff + 32;
    let strtab_off: u32 = code_off + code.len() as u32;
    let mut strtab = vec![0_u8];
    let name_idx = strtab.len() as u32;
    strtab.extend_from_slice(func_name.as_bytes());
    strtab.push(0);
    let symtab_off: u32 = strtab_off + strtab.len() as u32;
    let mut symtab = vec![0_u8; 32]; // entry 0 = null, entry 1 = func_name
    symtab[16..20].copy_from_slice(&name_idx.to_le_bytes());
    symtab[20..24].copy_from_slice(&func_addr.to_le_bytes());
    symtab[24..28].copy_from_slice(&(code.len() as u32).to_le_bytes());
    symtab[28] = STT_FUNC | (1 << 4); // STB_GLOBAL | STT_FUNC
    symtab[30] = 1; // Of some section

    let shoff: u32 = symtab_off + symtab.len() as u32;
    let mut out = vec![0_u8; 52];
    out[0..4].copy_from_slice(&ELF_MAGIC);
    out[4] = ELFCLASS32;
    out[5] = ELFDATA2LSB;
    out[6] = 1; // EV_CURRENT
    out[16..18].copy_from_slice(&2_u16.to_le_bytes()); // ET_EXEC
    out[18..20].copy_from_slice(&machine.to_le_bytes());
    out[20..24].copy_from_slice(&1_u32.to_le_bytes());
    out[24..28].copy_from_slice(&func_addr.to_le_bytes()); // e_entry
    out[28..32].copy_from_slice(&phoff.to_le_bytes());
    out[32..36].copy_from_slice(&shoff.to_le_bytes());
    out[40..42].copy_from_slice(&52_u16.to_le_bytes());
    out[42..44].copy_from_slice(&32_u16.to_le_bytes());
    out[44..46].copy_from_slice(&1_u16.to_le_bytes()); // 1 phdr
    out[46..48].copy_from_slice(&40_u16.to_le_bytes());
    out[48..50].copy_from_slice(&3_u16.to_le_bytes()); // 3 shdrs: null, symtab, strtab

    // Program header (32 bytes)
    let mut ph = vec![0_u8; 32];
    ph[0..4].copy_from_slice(&PT_LOAD.to_le_bytes());
    ph[4..8].copy_from_slice(&code_off.to_le_bytes());
    ph[8..12].copy_from_slice(&base_addr.to_le_bytes());
    ph[12..16].copy_from_slice(&base_addr.to_le_bytes());
    ph[16..20].copy_from_slice(&(code.len() as u32).to_le_bytes());
    ph[20..24].copy_from_slice(&(code.len() as u32).to_le_bytes());
    out.extend_from_slice(&ph);
    out.extend_from_slice(code);
    out.extend_from_slice(&strtab);
    out.extend_from_slice(&symtab);

    // 3 Section headers (3 * 40 bytes): [0]=NULL, [1]=SHT_SYMTAB (link=2), [2]=SHT_STRTAB
    out.extend_from_slice(&[0_u8; 40]);
    let mut sh1 = vec![0_u8; 40];
    sh1[4..8].copy_from_slice(&SHT_SYMTAB.to_le_bytes());
    sh1[16..20].copy_from_slice(&symtab_off.to_le_bytes());
    sh1[20..24].copy_from_slice(&(symtab.len() as u32).to_le_bytes());
    sh1[24..28].copy_from_slice(&2_u32.to_le_bytes()); // sh_link = 2 (strtab)
    sh1[36..40].copy_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&sh1);
    let mut sh2 = vec![0_u8; 40];
    sh2[4..8].copy_from_slice(&3_u32.to_le_bytes()); // SHT_STRTAB
    sh2[16..20].copy_from_slice(&strtab_off.to_le_bytes());
    sh2[20..24].copy_from_slice(&(strtab.len() as u32).to_le_bytes());
    out.extend_from_slice(&sh2);
    out
}

/// Build a minimal valid AVR ELF32 binary in memory (useful for roundtrip testing).
#[cfg(test)]
pub(crate) fn build_test_avr_elf(words: &[u16], func_name: &str) -> Vec<u8> {
    let mut code = Vec::with_capacity(words.len() * 2);
    for &w in words {
        code.extend_from_slice(&w.to_le_bytes());
    }
    build_test_elf(EM_AVR, 0, &code, func_name, 0)
}
