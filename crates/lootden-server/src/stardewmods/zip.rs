//! Just enough of the zip format to read the small files in a mod's zip (its manifest.json files)
//! without unpacking it: the central directory lists every entry, and each wanted one is read and
//! inflated on its own. Zip64 archives (over 4 GB) aren't mods and aren't read.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub name: String,
    pub method: u16,
    pub compressed_size: u64,
    pub size: u64,
    pub offset: u64,
}

const EOCD: u32 = 0x0605_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn read_at(f: &mut File, buf: &mut [u8], at: u64) -> std::io::Result<()> {
    f.seek(SeekFrom::Start(at))?;
    // Short reads leave zeros, as Node's fh.read does past the end.
    let mut got = 0;
    while got < buf.len() {
        let n = f.read(&mut buf[got..])?;
        if n == 0 {
            break;
        }
        got += n;
    }
    Ok(())
}

fn io(e: std::io::Error) -> String {
    e.to_string()
}

pub fn zip_entries(file: &Path) -> Result<Vec<ZipEntry>, String> {
    let mut f = File::open(file).map_err(io)?;
    let size = f.metadata().map_err(io)?.len();
    if size < 22 {
        return Err("That isn't a zip file".into());
    }
    // The end record is in the last 64 KB (its comment is at most 65535 bytes).
    let tail_len = size.min(22 + 65_535) as usize;
    let mut tail = vec![0u8; tail_len];
    read_at(&mut f, &mut tail, size - tail_len as u64).map_err(io)?;
    let at = (0..=tail_len - 22)
        .rev()
        .find(|&i| u32_at(&tail, i) == EOCD)
        .ok_or("That isn't a zip file")?;
    let count = u16_at(&tail, at + 10);
    let cd_size = u32_at(&tail, at + 12) as u64;
    let cd_offset = u32_at(&tail, at + 16) as u64;
    if count == 0xffff || cd_offset == 0xffff_ffff {
        return Err("That zip is too big to be a mod".into());
    }
    if cd_offset + cd_size > size {
        return Err("That zip is damaged".into());
    }
    let mut cd = vec![0u8; cd_size as usize];
    read_at(&mut f, &mut cd, cd_offset).map_err(io)?;
    let mut out = Vec::new();
    let mut p = 0;
    for _ in 0..count {
        if p + 46 > cd.len() {
            break;
        }
        if u32_at(&cd, p) != CENTRAL {
            return Err("That zip is damaged".into());
        }
        let flags = u16_at(&cd, p + 8);
        let name_len = u16_at(&cd, p + 28) as usize;
        let extra_len = u16_at(&cd, p + 30) as usize;
        let comment_len = u16_at(&cd, p + 32) as usize;
        let raw = &cd[p + 46..(p + 46 + name_len).min(cd.len())];
        let name = if flags & 0x800 != 0 {
            String::from_utf8_lossy(raw).into_owned()
        } else {
            raw.iter().map(|&b| b as char).collect() // latin1
        };
        out.push(ZipEntry {
            name: name.replace('\\', "/"),
            method: u16_at(&cd, p + 10),
            compressed_size: u32_at(&cd, p + 20) as u64,
            size: u32_at(&cd, p + 24) as u64,
            offset: u32_at(&cd, p + 42) as u64,
        });
        p += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

/// One entry's bytes (stored or deflated); refuses anything over `max_bytes`.
pub fn read_zip_entry(file: &Path, entry: &ZipEntry, max_bytes: u64) -> Result<Vec<u8>, String> {
    if entry.size > max_bytes || entry.compressed_size > max_bytes {
        return Err(format!("{} is too big", entry.name));
    }
    if entry.method != 0 && entry.method != 8 {
        return Err(format!("{} is packed in a way LootDen can't read", entry.name));
    }
    let mut f = File::open(file).map_err(io)?;
    let mut head = [0u8; 30];
    read_at(&mut f, &mut head, entry.offset).map_err(io)?;
    if u32_at(&head, 0) != LOCAL {
        return Err("That zip is damaged".into());
    }
    let start = entry.offset + 30 + u16_at(&head, 26) as u64 + u16_at(&head, 28) as u64;
    let mut data = vec![0u8; entry.compressed_size as usize];
    read_at(&mut f, &mut data, start).map_err(io)?;
    if entry.method == 0 {
        return Ok(data);
    }
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(&data[..])
        .take(max_bytes + 1)
        .read_to_end(&mut out)
        .map_err(io)?;
    if out.len() as u64 > max_bytes {
        return Err("Cannot create a Buffer larger than the limit".into());
    }
    Ok(out)
}
