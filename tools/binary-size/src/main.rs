//! `binary-size <binary-or-json> [--base <binary-or-json>] [--top <n>] [--html <path>] [--emit-json <path>] [--name <label>]`:
//! measure a browser `.wasm` module (by crate and function, with brotli) or a
//! native ELF shared library (stripped, by tracked ELF sections, with gzip), or
//! compare it against a baseline binary or JSON snapshot previously written by
//! `--emit-json`.

mod native;
mod text;
mod treemap;
mod wasm;

use std::collections::BTreeMap;
use std::io::{IsTerminal as _, Write as _};
use std::path::Path;
use std::process::ExitCode;

use serde::Deserialize;

pub(crate) const SNAPSHOT_FORMAT: u32 = 1;

const USAGE: &str = "usage: binary-size <binary-or-json> [--base <binary-or-json>] [--top <n>] [--html <path>] [--emit-json <path>] [--name <label>]

Reads COLUMNS for the width to cut names to, and colors changes on a terminal
unless NO_COLOR is set.";

enum Measurement {
    Wasm(wasm::Sizes),
    Native(native::Sizes),
}

#[derive(Deserialize)]
struct SnapshotHeader {
    format: u32,
    kind: String,
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            // A closed pipe (`| head`) isn't an error.
            let _ = std::io::stdout().write_all(report.as_bytes());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("binary-size: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<String, String> {
    let mut input = None;
    let mut base = None;
    let mut html = None;
    let mut emit_json = None;
    let mut name = None;
    let mut top = 20;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--base" => base = Some(args.next().ok_or(USAGE)?),
            "--html" => html = Some(args.next().ok_or(USAGE)?),
            "--emit-json" => emit_json = Some(args.next().ok_or(USAGE)?),
            "--name" => name = Some(args.next().ok_or(USAGE)?),
            "--top" => top = args.next().and_then(|n| n.parse().ok()).ok_or(USAGE)?,
            "-h" | "--help" => return Ok(format!("{USAGE}\n")),
            _ if input.is_none() && !arg.starts_with('-') => input = Some(arg),
            _ => return Err(USAGE.into()),
        }
    }
    let input = input.ok_or(USAGE)?;
    let (mut title, current) = read_input(Path::new(&input))?;
    if let Some(label) = name {
        title = label;
    }
    let base = base.map(|path| read_input(Path::new(&path)).map(|(_, sizes)| sizes)).transpose()?;

    if let Some(path) = emit_json {
        let json = current.to_snapshot_json(&title)?;
        let out = Path::new(&path);
        if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(out, json).map_err(|e| format!("{path}: {e}"))?;
    }

    let style = text::Style {
        width: std::env::var("COLUMNS").ok().and_then(|columns| columns.parse().ok()),
        color: std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()),
    };

    match (&current, &base) {
        (Measurement::Wasm(sizes), None) => {
            if let Some(path) = html {
                write_treemap(&path, &title, sizes, None)?;
            }
            Ok(text::report_wasm(&title, sizes, top, style))
        }
        (Measurement::Wasm(sizes), Some(Measurement::Wasm(base))) => {
            if let Some(path) = html {
                write_treemap(&path, &title, sizes, Some(base))?;
            }
            Ok(text::compare_wasm(&title, base, sizes, top, style))
        }
        (Measurement::Native(sizes), None) => {
            if html.is_some() {
                return Err("--html treemap output is only supported for WebAssembly modules".into());
            }
            Ok(text::report_native(&title, sizes, style))
        }
        (Measurement::Native(sizes), Some(Measurement::Native(base))) => {
            if html.is_some() {
                return Err("--html treemap output is only supported for WebAssembly modules".into());
            }
            Ok(text::compare_native(&title, base, sizes, style))
        }
        (Measurement::Wasm(_), Some(Measurement::Native(_))) | (Measurement::Native(_), Some(Measurement::Wasm(_))) => {
            Err("cannot compare a WebAssembly module against a native binary".into())
        }
    }
}

fn write_treemap(path: &str, title: &str, sizes: &wasm::Sizes, base: Option<&wasm::Sizes>) -> Result<(), String> {
    std::fs::write(path, treemap::page(title, sizes, base)).map_err(|e| format!("{path}: {e}"))?;
    eprintln!("binary-size: wrote {path}");
    Ok(())
}

fn read_input(path: &Path) -> Result<(String, Measurement), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let fallback_title =
        path.file_name().map_or_else(|| path.display().to_string(), |file| file.to_string_lossy().into_owned());
    if bytes.starts_with(b"\0asm") {
        let sizes = wasm::Sizes::parse(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok((fallback_title, Measurement::Wasm(sizes)));
    }
    if bytes.starts_with(b"\x7fELF") {
        let sizes = native::Sizes::measure(path)?;
        return Ok((fallback_title, Measurement::Native(sizes)));
    }
    let header: SnapshotHeader = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    if header.format != SNAPSHOT_FORMAT {
        return Err(format!("{}: unsupported snapshot format {}", path.display(), header.format));
    }
    match header.kind.as_str() {
        "wasm" => {
            let (title, sizes) = wasm::Sizes::from_snapshot_json(&bytes, fallback_title)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            Ok((title, Measurement::Wasm(sizes)))
        }
        "native" => {
            let (title, sizes) = native::Sizes::from_snapshot_json(&bytes, fallback_title)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            Ok((title, Measurement::Native(sizes)))
        }
        other => Err(format!("{}: unsupported snapshot kind {other:?}", path.display())),
    }
}

impl Measurement {
    fn to_snapshot_json(&self, name: &str) -> Result<String, String> {
        match self {
            Self::Wasm(sizes) => sizes.to_snapshot_json(name),
            Self::Native(sizes) => sizes.to_snapshot_json(name),
        }
    }
}

/// The entries, largest first.
pub(crate) fn largest<'a>(sizes: &BTreeMap<&'a str, u64>) -> Vec<(&'a str, u64)> {
    let mut entries: Vec<_> = sizes.iter().map(|(name, bytes)| (*name, *bytes)).collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    entries
}

/// The entries whose size changed, as (name, base, size), largest change
/// first; an entry one side lacks has size 0 there.
pub(crate) fn changes<'a>(base: &BTreeMap<&'a str, u64>, sizes: &BTreeMap<&'a str, u64>) -> Vec<(&'a str, u64, u64)> {
    let mut names: Vec<&str> = base.keys().chain(sizes.keys()).copied().collect();
    names.sort_unstable();
    names.dedup();
    let mut changes: Vec<_> = names
        .into_iter()
        .map(|name| (name, base.get(name).copied().unwrap_or(0), sizes.get(name).copied().unwrap_or(0)))
        .filter(|(_, old, new)| old != new)
        .collect();
    changes.sort_by_key(|(_, old, new)| std::cmp::Reverse(new.abs_diff(*old)));
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_put_the_largest_first() {
        let base = BTreeMap::from([("a", 10), ("b", 100), ("c", 5)]);
        let sizes = BTreeMap::from([("a", 50), ("b", 100), ("d", 1)]);
        assert_eq!(changes(&base, &sizes), [("a", 10, 50), ("c", 5, 0), ("d", 0, 1)]);
    }

    #[test]
    fn read_input_auto_detects_wasm_and_native_snapshots() {
        let dir = tempfile::tempdir().unwrap();

        let wasm_sizes = wasm::Sizes::parse(&wasm::tests::module([10, 4], true)).unwrap();
        let wasm_path = dir.path().join("wasm.json");
        std::fs::write(&wasm_path, wasm_sizes.to_snapshot_json("maplibre_native_c_bg.wasm").unwrap()).unwrap();
        let (wasm_title, loaded_wasm) = read_input(&wasm_path).unwrap();
        assert_eq!(wasm_title, "maplibre_native_c_bg.wasm");
        assert!(matches!(loaded_wasm, Measurement::Wasm(ref s) if s.total == wasm_sizes.total));

        let native_sizes =
            native::Sizes { total: 10_240, gzip: 4_096, sections: BTreeMap::from([(".text".to_owned(), 8_192)]) };
        let native_path = dir.path().join("native.json");
        std::fs::write(&native_path, native_sizes.to_snapshot_json("libmaplibre_native_c.so").unwrap()).unwrap();
        let (native_title, loaded_native) = read_input(&native_path).unwrap();
        assert_eq!(native_title, "libmaplibre_native_c.so");
        assert!(matches!(loaded_native, Measurement::Native(ref s) if *s == native_sizes));
    }
}
