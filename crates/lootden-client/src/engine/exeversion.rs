//! The version stamped on a Windows executable (TS `exeversion.ts`).

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

/// VS_FIXEDFILEINFO's signature, which starts the numbers in an exe's version resource.
const FIXED_SIGNATURE: u32 = 0xfeef_04bd;
/// Resource sections hold icons too; a version resource lives well inside this.
const MAX_RESOURCES: u32 = 64 * 1024 * 1024;

type Key = (u64, Option<SystemTime>);
type Cache = HashMap<PathBuf, (Key, Option<String>)>;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

/// The file version stamped on a Windows executable ("1.0.141.13368"), read from its version
/// resource, or None when it has none (or isn't an exe). Falls back to the product version when
/// the file version is all zeros. Reads only the headers and the resource section.
pub fn exe_version(file: &Path) -> Option<String> {
    let m = std::fs::metadata(file).ok().filter(|m| m.is_file())?;
    let key = (m.len(), m.modified().ok());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((k, v)) = cache.get(file)
        && *k == key
    {
        return v.clone();
    }
    let v = read_version(file).ok().flatten();
    cache.insert(file.to_path_buf(), (key, v.clone()));
    v
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn read_version(file: &Path) -> std::io::Result<Option<String>> {
    let mut f = std::fs::File::open(file)?;
    let mut read = |pos: u64, len: usize| -> std::io::Result<Vec<u8>> {
        f.seek(SeekFrom::Start(pos))?;
        let mut buf = Vec::with_capacity(len);
        (&mut f).take(len as u64).read_to_end(&mut buf)?;
        Ok(buf)
    };
    let dos = read(0, 64)?;
    if dos.len() < 64 || &dos[..2] != b"MZ" {
        return Ok(None);
    }
    let pe_at = u64::from(u32_at(&dos, 0x3c).unwrap_or(0));
    let coff = read(pe_at, 24)?;
    if coff.len() < 24 || u32_at(&coff, 0) != Some(0x0000_4550) {
        return Ok(None);
    }
    let sections = usize::from(u16_at(&coff, 6).unwrap_or(0));
    let optional = u64::from(u16_at(&coff, 20).unwrap_or(0));
    let table = read(pe_at + 24 + optional, sections * 40)?;
    let mut i = 0;
    while i + 40 <= table.len() {
        let name = &table[i..i + 8];
        let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(8)];
        if name == b".rsrc" {
            let size = u32_at(&table, i + 16).unwrap_or(0).min(MAX_RESOURCES);
            let at = u64::from(u32_at(&table, i + 20).unwrap_or(0));
            return Ok(parse_version_resource(&read(at, size as usize)?));
        }
        i += 40;
    }
    Ok(None)
}

/// Finds the VS_VERSION_INFO block in a resource section and reads its fixed version numbers.
pub fn parse_version_resource(rsrc: &[u8]) -> Option<String> {
    let key: Vec<u8> = "VS_VERSION_INFO".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut from = 0;
    while let Some(off) = find(&rsrc[from..], &key) {
        let at = from + off;
        // The key is followed by padding to a 4-byte boundary, then VS_FIXEDFILEINFO.
        let end = at + key.len() + 2;
        let mut p = end;
        while p <= end + 6 && p + 24 <= rsrc.len() {
            if u32_at(rsrc, p) == Some(FIXED_SIGNATURE) {
                let file = [u32_at(rsrc, p + 8)?, u32_at(rsrc, p + 12)?];
                let product = [u32_at(rsrc, p + 16)?, u32_at(rsrc, p + 20)?];
                let pick = if file[0] != 0 || file[1] != 0 { file } else { product };
                if pick[0] == 0 && pick[1] == 0 {
                    return None;
                }
                return Some(format!(
                    "{}.{}.{}.{}",
                    pick[0] >> 16,
                    pick[0] & 0xffff,
                    pick[1] >> 16,
                    pick[1] & 0xffff
                ));
            }
            p += 2;
        }
        from = at + 2;
    }
    None
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fixed_version_after_the_key() {
        let mut r = vec![0u8; 10];
        r.extend("VS_VERSION_INFO".encode_utf16().flat_map(u16::to_le_bytes));
        r.extend([0, 0, 0, 0]);
        r.extend(FIXED_SIGNATURE.to_le_bytes());
        r.extend(0x0001_0000u32.to_le_bytes()); // struct version
        r.extend(0x0001_0000u32.to_le_bytes()); // file version 1.0
        r.extend(0x008d_3400u32.to_le_bytes()); // .141.13312
        r.extend([0; 8]);
        assert_eq!(parse_version_resource(&r).as_deref(), Some("1.0.141.13312"));
        assert_eq!(parse_version_resource(b"nothing"), None);
    }

    #[test]
    fn this_test_binary_is_read_without_trouble() {
        let me = std::env::current_exe().unwrap();
        // Rust test binaries carry no version resource; the point is that it doesn't fail.
        let _ = exe_version(&me);
        assert_eq!(exe_version(Path::new("no such file")), None);
    }
}
