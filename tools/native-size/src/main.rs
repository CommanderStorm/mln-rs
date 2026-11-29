//! `native-size <binary> [--base <binary-or-json>] [--emit-json <path>] [--name <label>]`:
//! measure a stripped native ELF shared library's total size, gzipped size,
//! and tracked ELF sections, or compare it against a baseline binary or JSON
//! snapshot.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};

const SNAPSHOT_FORMAT: u32 = 1;

const TRACKED_SECTIONS: &[&str] = &[".text", ".rodata", ".data", ".data.rel.ro", ".eh_frame", ".dynstr", ".dynsym"];

const USAGE: &str =
    "usage: native-size <binary-or-json> [--base <binary-or-json>] [--emit-json <path>] [--name <label>]";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Snapshot {
    format: u32,
    kind: String,
    name: String,
    total: u64,
    gzip: u64,
    sections: BTreeMap<String, u64>,
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            let _ = std::io::stdout().write_all(report.as_bytes());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("native-size: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<String, String> {
    let mut input = None;
    let mut base = None;
    let mut emit_json = None;
    let mut name = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--base" => base = Some(args.next().ok_or(USAGE)?),
            "--emit-json" => emit_json = Some(args.next().ok_or(USAGE)?),
            "--name" => name = Some(args.next().ok_or(USAGE)?),
            "-h" | "--help" => return Ok(format!("{USAGE}\n")),
            _ if input.is_none() && !arg.starts_with('-') => input = Some(arg),
            _ => return Err(USAGE.into()),
        }
    }
    let input = input.ok_or(USAGE)?;
    let mut current = read_input(Path::new(&input))?;
    if let Some(label) = name {
        current.name = label;
    }
    let base = base.map(|path| read_input(Path::new(&path))).transpose()?;

    if let Some(path) = emit_json {
        let out = Path::new(&path);
        if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let json = serde_json::to_string(&current).map_err(|e| e.to_string())?;
        std::fs::write(out, json).map_err(|e| format!("{path}: {e}"))?;
    }

    Ok(match &base {
        Some(base) => format_compare(base, &current),
        None => format_report(&current),
    })
}

fn read_input(path: &Path) -> Result<Snapshot, String> {
    let raw = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if raw.starts_with(b"{") {
        let snapshot: Snapshot = serde_json::from_slice(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
        if snapshot.format != SNAPSHOT_FORMAT {
            return Err(format!("{}: unsupported snapshot format {}", path.display(), snapshot.format));
        }
        return Ok(snapshot);
    }
    measure_native(path)
}

fn measure_native(path: &Path) -> Result<Snapshot, String> {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |file| file.to_string_lossy().into_owned());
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
    Ok(Snapshot { format: SNAPSHOT_FORMAT, kind: "native".to_owned(), name, total: bytes.len() as u64, gzip, sections })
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
    let endian = bytes[5]; // 1 = little, 2 = big
    let le = match endian {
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

fn format_kib(bytes: u64) -> String {
    let tenths = (bytes as f64 / 102.4).round() as u64;
    format!("{}.{} KiB", tenths / 10, tenths % 10)
}

fn format_delta(base: u64, now: u64) -> String {
    let sign = if now >= base { '+' } else { '-' };
    let diff = now.abs_diff(base);
    let pct = if base == 0 { "new".to_owned() } else { format!("{sign}{:.1}%", 100.0 * diff as f64 / base as f64) };
    format!("{sign}{} ({pct})", format_kib(diff))
}

fn format_report(snapshot: &Snapshot) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}: {} stripped, {} with gzip",
        snapshot.name,
        format_kib(snapshot.total),
        format_kib(snapshot.gzip)
    );
    for (section, &size) in &snapshot.sections {
        let _ = writeln!(out, "  {:>12}  {section}", format_kib(size));
    }
    out
}

fn format_compare(base: &Snapshot, now: &Snapshot) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}: {}, {} from {}",
        now.name,
        format_kib(now.total),
        format_delta(base.total, now.total),
        format_kib(base.total)
    );
    let _ = writeln!(
        out,
        "with gzip: {}, {} from {}",
        format_kib(now.gzip),
        format_delta(base.gzip, now.gzip),
        format_kib(base.gzip)
    );
    let mut keys: Vec<&str> = base.sections.keys().chain(now.sections.keys()).map(String::as_str).collect();
    keys.sort_unstable();
    keys.dedup();
    for key in keys {
        let old = base.sections.get(key).copied().unwrap_or(0);
        let new = now.sections.get(key).copied().unwrap_or(0);
        if old != new {
            let _ = writeln!(out, "  {key}: {} -> {} ({})", format_kib(old), format_kib(new), format_delta(old, new));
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
    fn snapshot_json_round_trips_and_compares() {
        let dir = tempfile::tempdir().unwrap();
        let base_path = dir.path().join("base.json");
        let now_path = dir.path().join("now.json");
        let base = Snapshot {
            format: SNAPSHOT_FORMAT,
            kind: "native".to_owned(),
            name: "libmaplibre_native_c.so".to_owned(),
            total: 10_240,
            gzip: 4_096,
            sections: BTreeMap::from([(".text".to_owned(), 8_192)]),
        };
        let now = Snapshot {
            format: SNAPSHOT_FORMAT,
            kind: "native".to_owned(),
            name: "libmaplibre_native_c.so".to_owned(),
            total: 12_288,
            gzip: 4_608,
            sections: BTreeMap::from([(".text".to_owned(), 10_240)]),
        };
        std::fs::write(&base_path, serde_json::to_string(&base).unwrap()).unwrap();
        std::fs::write(&now_path, serde_json::to_string(&now).unwrap()).unwrap();

        let loaded_base = read_input(&base_path).unwrap();
        let loaded_now = read_input(&now_path).unwrap();
        assert_eq!(loaded_base, base);
        let diff = format_compare(&loaded_base, &loaded_now);
        assert!(diff.contains("+2.0 KiB (+20.0%)"), "{diff}");
        assert!(diff.contains(".text:"), "{diff}");
    }
}
