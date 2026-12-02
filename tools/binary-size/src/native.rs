//! Native ELF shared-library size analysis: stripping, tracked ELF section
//! sizes, and gzip compression sizing.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};

use crate::SNAPSHOT_FORMAT;

const TRACKED_SECTIONS: &[&str] = &[".text", ".rodata", ".data", ".data.rel.ro", ".eh_frame", ".dynstr", ".dynsym"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sizes {
    pub(crate) total: u64,
    pub(crate) gzip: u64,
    pub(crate) sections: BTreeMap<String, u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Snapshot {
    format: u32,
    kind: String,
    name: String,
    total: u64,
    gzip: u64,
    sections: BTreeMap<String, u64>,
}

impl Sizes {
    pub(crate) fn from_snapshot_json(bytes: &[u8], fallback_title: String) -> Result<(String, Self), String> {
        let snapshot: Snapshot = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let title = if snapshot.name.is_empty() { fallback_title } else { snapshot.name };
        Ok((title, Self { total: snapshot.total, gzip: snapshot.gzip, sections: snapshot.sections }))
    }

    pub(crate) fn to_snapshot_json(&self, name: &str) -> Result<String, String> {
        let snapshot = Snapshot {
            format: SNAPSHOT_FORMAT,
            kind: "native".to_owned(),
            name: name.to_owned(),
            total: self.total,
            gzip: self.gzip,
            sections: self.sections.clone(),
        };
        serde_json::to_string(&snapshot).map_err(|e| e.to_string())
    }

    pub(crate) fn measure(path: &Path) -> Result<Self, String> {
        let name =
            path.file_name().map_or_else(|| path.display().to_string(), |file| file.to_string_lossy().into_owned());
        let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
        let copy = dir.path().join(&name);
        std::fs::copy(path, &copy).map_err(|e| format!("{}: {e}", path.display()))?;

        for tool in ["llvm-strip", "strip"] {
            if let Ok(status) =
                Command::new(tool).args(["--strip-all"]).arg(&copy).stdin(Stdio::null()).stdout(Stdio::null()).status()
                && status.success()
            {
                break;
            }
        }

        let bytes = std::fs::read(&copy).map_err(|e| format!("{}: {e}", copy.display()))?;
        let sections = parse_elf_sections(&bytes);
        let gzip = gzip_len(&bytes)?;
        Ok(Self { total: bytes.len() as u64, gzip, sections })
    }

    pub(crate) fn sections_map(&self) -> BTreeMap<&str, u64> {
        self.sections.iter().map(|(name, &size)| (name.as_str(), size)).collect()
    }
}

fn gzip_len(bytes: &[u8]) -> Result<u64, String> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).map_err(|e| format!("gzip: {e}"))?;
    let out = encoder.finish().map_err(|e| format!("gzip: {e}"))?;
    Ok(out.len() as u64)
}

/// Parses tracked ELF32/ELF64 section sizes directly from an ELF image.
fn parse_elf_sections(bytes: &[u8]) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    if bytes.len() < 52 || &bytes[0..4] != b"\x7fELF" {
        return out;
    }
    let class = bytes[4]; // 1 = ELF32, 2 = ELF64
    let le = match bytes[5] {
        1 => true,
        2 => false,
        _ => return out,
    };

    let read_u16 = |offset: usize| -> Option<u16> {
        let slice: [u8; 2] = bytes.get(offset..offset + 2)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(slice) } else { u16::from_be_bytes(slice) })
    };
    let read_u32 = |offset: usize| -> Option<u32> {
        let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(slice) } else { u32::from_be_bytes(slice) })
    };
    let read_u64 = |offset: usize| -> Option<u64> {
        let slice: [u8; 8] = bytes.get(offset..offset + 8)?.try_into().ok()?;
        Some(if le { u64::from_le_bytes(slice) } else { u64::from_be_bytes(slice) })
    };

    let (shoff, shentsize, shnum, shstrndx) = match class {
        1 => {
            let Some(shoff) = read_u32(32).map(u64::from) else { return out };
            let Some(shentsize) = read_u16(46).map(usize::from) else { return out };
            let Some(shnum) = read_u16(48).map(usize::from) else { return out };
            let Some(shstrndx) = read_u16(50).map(usize::from) else { return out };
            (shoff, shentsize, shnum, shstrndx)
        }
        2 => {
            if bytes.len() < 64 {
                return out;
            }
            let Some(shoff) = read_u64(40) else { return out };
            let Some(shentsize) = read_u16(58).map(usize::from) else { return out };
            let Some(shnum) = read_u16(60).map(usize::from) else { return out };
            let Some(shstrndx) = read_u16(62).map(usize::from) else { return out };
            (shoff, shentsize, shnum, shstrndx)
        }
        _ => return out,
    };

    if shoff == 0 || shentsize == 0 || shnum == 0 || shstrndx >= shnum {
        return out;
    }
    let Some(shoff) = usize::try_from(shoff).ok() else { return out };
    let section_entry = |index: usize| -> Option<(usize, u64, u64)> {
        let base = shoff.checked_add(index.checked_mul(shentsize)?)?;
        if class == 1 {
            let name_off = usize::try_from(read_u32(base)?).ok()?;
            let offset = u64::from(read_u32(base + 16)?);
            let size = u64::from(read_u32(base + 20)?);
            Some((name_off, offset, size))
        } else {
            let name_off = usize::try_from(read_u32(base)?).ok()?;
            let offset = read_u64(base + 24)?;
            let size = read_u64(base + 32)?;
            Some((name_off, offset, size))
        }
    };

    let Some((_, str_off, str_size)) = section_entry(shstrndx) else { return out };
    let Some(str_start) = usize::try_from(str_off).ok() else { return out };
    let Some(str_end) = usize::try_from(str_size).ok().and_then(|n| str_start.checked_add(n)) else { return out };
    let Some(strtab) = bytes.get(str_start..str_end) else { return out };

    for index in 0..shnum {
        let Some((name_off, _, size)) = section_entry(index) else { continue };
        if size == 0 {
            continue;
        }
        let Some(tail) = strtab.get(name_off..) else { continue };
        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
        let Ok(name) = std::str::from_utf8(&tail[..end]) else { continue };
        if TRACKED_SECTIONS.contains(&name) {
            out.insert(name.to_owned(), size);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal little-endian ELF64 with `.text`, `.rodata`, `.bss`,
    /// and `.shstrtab` section headers.
    fn synthetic_elf64(text_size: u64, rodata_size: u64) -> Vec<u8> {
        let strtab = b"\0.text\0.rodata\0.bss\0.shstrtab\0";
        let strtab_off = 64u64;
        let shoff = strtab_off + strtab.len() as u64;
        let shnum = 5u16; // NULL, .text, .rodata, .bss, .shstrtab
        let shstrndx = 4u16;

        let mut buf = vec![0u8; shoff as usize + usize::from(shnum) * 64];
        buf[0..4].copy_from_slice(b"\x7fELF");
        buf[4] = 2; // ELF64
        buf[5] = 1; // little-endian
        buf[40..48].copy_from_slice(&shoff.to_le_bytes());
        buf[58..60].copy_from_slice(&64u16.to_le_bytes());
        buf[60..62].copy_from_slice(&shnum.to_le_bytes());
        buf[62..64].copy_from_slice(&shstrndx.to_le_bytes());
        buf[strtab_off as usize..strtab_off as usize + strtab.len()].copy_from_slice(strtab);

        let mut write_sh = |idx: usize, name_off: u32, offset: u64, size: u64| {
            let base = shoff as usize + idx * 64;
            buf[base..base + 4].copy_from_slice(&name_off.to_le_bytes());
            buf[base + 24..base + 32].copy_from_slice(&offset.to_le_bytes());
            buf[base + 32..base + 40].copy_from_slice(&size.to_le_bytes());
        };
        write_sh(1, 1, 0, text_size); // .text
        write_sh(2, 7, 0, rodata_size); // .rodata
        write_sh(3, 15, 0, 4096); // .bss (ignored, not in TRACKED_SECTIONS)
        write_sh(4, 20, strtab_off, strtab.len() as u64); // .shstrtab
        buf
    }

    #[test]
    fn parses_elf64_tracked_sections() {
        let elf = synthetic_elf64(0x000a_0000, 0x0001_0000);
        let sections = parse_elf_sections(&elf);
        assert_eq!(sections.get(".text"), Some(&0x000a_0000));
        assert_eq!(sections.get(".rodata"), Some(&0x0001_0000));
        assert!(!sections.contains_key(".bss"));
        assert!(!sections.contains_key(".shstrtab"));
    }

    #[test]
    fn snapshot_json_round_trips() {
        let sizes = Sizes { total: 10_240, gzip: 4_096, sections: BTreeMap::from([(".text".to_owned(), 8_192)]) };
        let json = sizes.to_snapshot_json("libmaplibre_native_c.so").unwrap();
        let (title, loaded) = Sizes::from_snapshot_json(json.as_bytes(), "fallback".to_owned()).unwrap();
        assert_eq!(title, "libmaplibre_native_c.so");
        assert_eq!(loaded, sizes);
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["kind"], "native");
        assert_eq!(parsed["sections"][".text"], 8_192);
    }
}
