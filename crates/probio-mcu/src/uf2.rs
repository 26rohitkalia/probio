//! UF2, the files that are dragged onto a board that shows itself as a USB drive.

/// How the chips are called in the file. One file can hold programs for several.
const RP2040: u32 = 0xE48B_FF56;
const STM32F0: u32 = 0x6478_24B6;
const STM32G0: u32 = 0x300F_5633;
const STM32F1: u32 = 0x5EE2_1072;
const STM32F4: u32 = 0x5775_5A57;

const BLOCK: usize = 512;

pub(crate) const IN_MEMORY: &str =
    "it was built to run from the memory (no_flash), and Probio starts programs in the flash";

use crate::avr::McuVariant;

#[must_use]
pub fn is_uf2(file: &[u8]) -> bool {
    file.starts_with(b"UF2\n")
}

/// Where the program for this chip begins in the flash, and its bytes.
///
/// # Errors
/// If the file is damaged, too large for the chip, or for others.
pub fn parse_uf2(file: &[u8], variant: McuVariant) -> Result<(u32, Vec<u8>), String> {
    let family = match variant {
        McuVariant::Rp2040 => Some(RP2040),
        McuVariant::Stm32F0 => Some(STM32F0),
        McuVariant::Stm32G0 => Some(STM32G0),
        McuVariant::Stm32F1 => Some(STM32F1),
        McuVariant::Stm32F4 => Some(STM32F4),
        _ => None,
    };
    let mut blocks: Vec<(u32, &[u8])> = Vec::new();
    let mut others = false;
    for block in file.chunks(BLOCK) {
        let word = |at: usize| {
            let bytes = block.get(at..at + 4)?;
            Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        };
        let whole = block.len() == BLOCK
            && word(0) == Some(0x0A32_4655)
            && word(4) == Some(0x9E5D_5157)
            && word(508) == Some(0x0AB1_6F30);
        let (true, Some(flags), Some(addr), Some(size), Some(of)) =
            (whole, word(8), word(12), word(16), word(28))
        else {
            return Err("the UF2 file is damaged".to_string());
        };
        // Not for the flash, or notes for whoever writes it.
        if flags & 0x1001 != 0 {
            continue;
        }
        if flags & 0x2000 != 0 && Some(of) != family {
            others = true;
            continue;
        }
        let data = block
            .get(32..32 + size as usize)
            .filter(|_| size <= 476)
            .ok_or("the UF2 file is damaged")?;
        blocks.push((addr, data));
    }
    let Some(first) = blocks.iter().map(|b| b.0).min() else {
        return Err(if others {
            format!("it was built for another chip than {}", variant.label())
        } else {
            "there is no program in it".to_string()
        });
    };
    if (0x2000_0000..0x3000_0000).contains(&first) {
        return Err(IN_MEMORY.to_string());
    }
    let base = if first < 0x1_0000 { 0 } else { first & !0xFFFF };
    let end = |b: &(u32, &[u8])| (b.0 - base) as usize + b.1.len();
    let size = blocks.iter().map(end).max().unwrap_or(0);
    if size > variant.max_flash_bytes() {
        return Err(format!(
            "it needs {} KB, and this chip has {} KB",
            size.div_ceil(1024),
            variant.max_flash_bytes() / 1024
        ));
    }
    let mut out = vec![0xFF; size];
    for (addr, data) in blocks {
        let at = (addr - base) as usize;
        out[at..at + data.len()].copy_from_slice(data);
    }
    Ok((base, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(family: u32, addr: u32, fill: u8) -> Vec<u8> {
        let mut b = Vec::new();
        for word in [0x0A32_4655, 0x9E5D_5157, 0x2000, addr, 256, 0, 1, family] {
            b.extend(u32::to_le_bytes(word));
        }
        b.resize(32 + 256, fill);
        b.resize(508, 0);
        b.extend(0x0AB1_6F30_u32.to_le_bytes());
        b
    }

    #[test]
    fn the_program_for_this_chip_is_taken_from_a_file_for_several() {
        const RP2350: u32 = 0xE48B_FF59;
        let file = [
            block(RP2350, 0x1000_0000, 9),
            block(RP2040, 0x1000_0100, 2),
            block(RP2040, 0x1000_0000, 1),
        ]
        .concat();
        assert!(is_uf2(&file));
        let (base, bytes) = parse_uf2(&file, McuVariant::Rp2040).unwrap();
        assert_eq!((base, bytes.len()), (0x1000_0000, 512));
        assert_eq!((bytes[0], bytes[256]), (1, 2));
        let other = parse_uf2(&file, McuVariant::Stm32F0).unwrap_err();
        assert!(other.contains("another chip"), "{other}");
        assert!(parse_uf2(&file[..700], McuVariant::Rp2040).is_err());
        let to_memory = block(RP2040, 0x2000_0000, 1);
        assert!(parse_uf2(&to_memory, McuVariant::Rp2040).is_err());
    }
}
