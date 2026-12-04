//! Crash-safe static PE & bundle VST3/VST2 scanner (zero `LoadLibrary` calls during scan).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{DiscoveredVstPlugin, VstFormat};

const MAX_SCAN_DEPTH: usize = 4;
const PE_MACHINE_AMD64: u16 = 0x8664;

/// Returns standard Windows x64 VST3 & VST2 directories that exist or are conventionally scanned.
#[must_use]
pub fn default_vst_scan_paths() -> Vec<String> {
    let mut paths = vec![
        r"C:\Program Files\Common Files\VST3".to_string(),
        r"C:\Program Files\VSTPlugins".to_string(),
        r"C:\Program Files\Steinberg\VSTPlugins".to_string(),
        r"C:\Program Files\Common Files\VST2".to_string(),
        r"C:\Program Files\Common Files\Steinberg\VST2".to_string(),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let user_vst3 = PathBuf::from(local).join("Programs").join("Common").join("VST3");
        paths.push(user_vst3.to_string_lossy().into_owned());
    }
    paths
}

/// Scans default Windows VST folders plus user-specified `custom_paths` safely without loading DLLs.
#[must_use]
pub fn scan_vst_plugins_in_paths(custom_paths: &[String]) -> Vec<DiscoveredVstPlugin> {
    let mut roots: Vec<PathBuf> = default_vst_scan_paths().into_iter().map(PathBuf::from).collect();
    for p in custom_paths {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            roots.push(PathBuf::from(trimmed));
        }
    }

    let mut seen = HashSet::<String>::new();
    let mut found = Vec::new();
    for root in roots {
        if root.exists() {
            walk_dir(&root, 0, &mut seen, &mut found);
        }
    }

    found.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.format_key().cmp(&b.format_key()))
    });
    found
}

impl DiscoveredVstPlugin {
    fn format_key(&self) -> u8 {
        match self.format {
            VstFormat::Vst3 => 0,
            VstFormat::Vst2 => 1,
        }
    }
}

fn normalize_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

fn walk_dir(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<String>,
    found: &mut Vec<DiscoveredVstPlugin>,
) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);

        if path.is_dir() {
            if ext.as_deref() == Some("vst3") {
                if let Some(plugin) = inspect_vst3_bundle_dir(&path) {
                    let key = normalize_key(&path);
                    if seen.insert(key) {
                        found.push(plugin);
                    }
                }
            } else {
                walk_dir(&path, depth + 1, seen, found);
            }
            continue;
        }

        if let Some(ext_str) = ext.as_deref() {
            match ext_str {
                "vst3" if is_pe_x64(&path) => {
                    let key = normalize_key(&path);
                    if seen.insert(key) {
                        let name = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("VST3 Plugin")
                            .to_string();
                        found.push(DiscoveredVstPlugin {
                            path: path.to_string_lossy().into_owned(),
                            name,
                            vendor: "VST3".to_string(),
                            format: VstFormat::Vst3,
                        });
                    }
                }
                "dll" if is_x64_vst2_dll(&path) => {
                    let key = normalize_key(&path);
                    if seen.insert(key) {
                        let name = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("VST2 Plugin")
                            .to_string();
                        found.push(DiscoveredVstPlugin {
                            path: path.to_string_lossy().into_owned(),
                            name,
                            vendor: "VST2".to_string(),
                            format: VstFormat::Vst2,
                        });
                    }
                }
                _ => {}
            }
        }
    }
}

fn inspect_vst3_bundle_dir(bundle: &Path) -> Option<DiscoveredVstPlugin> {
    let win64_dir = bundle.join("Contents").join("x86_64-win");
    let has_binary = fs::read_dir(&win64_dir).ok().is_some_and(|entries| {
        entries
            .flatten()
            .any(|e| e.path().is_file() && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3")))
    });
    if !has_binary {
        return None;
    }

    let fallback_name = bundle
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("VST3 Plugin")
        .to_string();

    let (name, vendor) = read_moduleinfo_metadata(bundle).unwrap_or((fallback_name, "VST3".to_string()));
    Some(DiscoveredVstPlugin {
        path: bundle.to_string_lossy().into_owned(),
        name,
        vendor,
        format: VstFormat::Vst3,
    })
}

fn read_moduleinfo_metadata(bundle: &Path) -> Option<(String, String)> {
    let candidates = [
        bundle.join("Contents").join("Resources").join("moduleinfo.json"),
        bundle.join("Contents").join("moduleinfo.json"),
    ];
    for candidate in candidates {
        let Ok(raw) = fs::read_to_string(candidate) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let name = val
            .get("Classes")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("Name"))
            .and_then(Value::as_str)
            .or_else(|| val.get("Name").and_then(Value::as_str))
            .map(ToOwned::to_owned);
        let vendor = val
            .get("Factory Info")
            .and_then(|f| f.get("Vendor"))
            .and_then(Value::as_str)
            .unwrap_or("VST3")
            .to_string();
        if let Some(n) = name {
            return Some((n, vendor));
        }
    }
    None
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let slice = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let slice = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Checks if a file is a valid 64-bit x86_64 Windows PE executable/DLL without mapping it.
pub(crate) fn is_pe_x64(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut header = [0_u8; 4096];
    let Ok(n) = f.read(&mut header) else {
        return false;
    };
    let buf = &header[..n];
    if buf.len() < 64 || read_u16_le(buf, 0) != Some(0x5A4D) {
        return false;
    }
    let Some(pe_off) = read_u32_le(buf, 0x3C).map(|v| v as usize) else {
        return false;
    };
    if read_u32_le(buf, pe_off) != Some(0x0000_4550) {
        return false;
    }
    read_u16_le(buf, pe_off + 4) == Some(PE_MACHINE_AMD64)
}

/// Checks PE32+ x64 headers + Export Directory to verify `VSTPluginMain` or `main` export without calling `LoadLibrary`.
pub(crate) fn is_x64_vst2_dll(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut hdr = vec![0_u8; 4096];
    let Ok(n) = f.read(&mut hdr) else {
        return false;
    };
    hdr.truncate(n);
    if hdr.len() < 64 || read_u16_le(&hdr, 0) != Some(0x5A4D) {
        return false;
    }
    let Some(pe_off) = read_u32_le(&hdr, 0x3C).map(|v| v as usize) else {
        return false;
    };
    if read_u32_le(&hdr, pe_off) != Some(0x0000_4550) {
        return false;
    }
    if read_u16_le(&hdr, pe_off + 4) != Some(PE_MACHINE_AMD64) {
        return false;
    }

    let Some(num_sections) = read_u16_le(&hdr, pe_off + 6).map(usize::from) else {
        return false;
    };
    let Some(opt_hdr_size) = read_u16_le(&hdr, pe_off + 20).map(usize::from) else {
        return false;
    };
    let opt_off = pe_off + 24;
    if read_u16_le(&hdr, opt_off) != Some(0x020B) {
        return false;
    }
    // DataDirectory[0] (Export Table) in PE32+ is at optional header + 112.
    let Some(export_rva) = read_u32_le(&hdr, opt_off + 112) else {
        return false;
    };
    let Some(export_size) = read_u32_le(&hdr, opt_off + 116) else {
        return false;
    };
    if export_rva == 0 || export_size < 40 {
        return false;
    }

    let sec_table_off = opt_off + opt_hdr_size;
    let Some(sec_end) = sec_table_off.checked_add(num_sections * 40) else {
        return false;
    };
    if sec_end > hdr.len() {
        return false;
    }

    let mut export_file_off = None;
    let mut export_sec_rva = 0_u32;
    let mut export_sec_raw = 0_u32;
    let mut export_sec_size = 0_u32;

    for idx in 0..num_sections {
        let s = sec_table_off + idx * 40;
        let virt_size = read_u32_le(&hdr, s + 8).unwrap_or(0);
        let virt_addr = read_u32_le(&hdr, s + 12).unwrap_or(0);
        let raw_size = read_u32_le(&hdr, s + 16).unwrap_or(0);
        let raw_ptr = read_u32_le(&hdr, s + 20).unwrap_or(0);
        let span = virt_size.max(raw_size);
        if export_rva >= virt_addr && export_rva < virt_addr.saturating_add(span) {
            export_sec_rva = virt_addr;
            export_sec_raw = raw_ptr;
            export_sec_size = raw_size;
            export_file_off = Some(raw_ptr + (export_rva - virt_addr));
            break;
        }
    }

    let Some(exp_off_u32) = export_file_off else {
        return false;
    };
    if export_sec_size == 0 || export_sec_size > 16 * 1024 * 1024 {
        return false;
    }

    // Read only the section containing exports instead of loading massive resource-heavy DLLs.
    let mut sec_buf = vec![0_u8; export_sec_size as usize];
    if f.seek(SeekFrom::Start(u64::from(export_sec_raw))).is_err() {
        return false;
    }
    if f.read_exact(&mut sec_buf).is_err() {
        return false;
    }

    let rel_exp = (exp_off_u32.saturating_sub(export_sec_raw)) as usize;
    let Some(num_names) = read_u32_le(&sec_buf, rel_exp + 24).map(|v| (v as usize).min(4096)) else {
        return false;
    };
    let Some(names_rva) = read_u32_le(&sec_buf, rel_exp + 32) else {
        return false;
    };
    if names_rva < export_sec_rva {
        return false;
    }
    let names_rel = (names_rva - export_sec_rva) as usize;

    for i in 0..num_names {
        let Some(name_rva) = read_u32_le(&sec_buf, names_rel + i * 4) else {
            break;
        };
        if name_rva < export_sec_rva {
            continue;
        }
        let name_rel = (name_rva - export_sec_rva) as usize;
        if name_rel >= sec_buf.len() {
            continue;
        }
        let tail = &sec_buf[name_rel..];
        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len().min(64));
        if let Ok(sym) = std::str::from_utf8(&tail[..end]) {
            if sym == "VSTPluginMain" || sym == "main" {
                return true;
            }
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_scan_paths_include_system_vst3_folder() {
        let paths = default_vst_scan_paths();
        assert!(paths.iter().any(|p| p.ends_with("VST3")));
    }

    #[test]
    fn non_pe_file_is_rejected_as_vst2_and_pe_without_loading() {
        let tmp = std::env::temp_dir().join("lunamix-fake-plugin.dll");
        let _ = fs::write(&tmp, b"NOT A PE FILE AT ALL");
        assert!(!is_pe_x64(&tmp));
        assert!(!is_x64_vst2_dll(&tmp));
        let _ = fs::remove_file(&tmp);
    }
}
