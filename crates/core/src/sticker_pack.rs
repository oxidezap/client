//! WhatsApp sticker archives. No member name ever becomes a filesystem path.

use std::{collections::HashSet, sync::Arc};

use flate2::{Crc, Decompress, FlushDecompress, Status};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_STICKER_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 64;
const MAX_TOTAL: usize = 24 * 1024 * 1024;
/// ZIP headers and incompressible deflate blocks can exceed the payload size.
pub const MAX_ARCHIVE_BYTES: usize = MAX_TOTAL + 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedStickerPack {
    pub hash: [u8; 32],
    pub name: String,
    pub tray_icon_file_name: Option<String>,
}

impl SavedStickerPack {
    pub fn valid_for(&self, zip: &[u8]) -> bool {
        zip.len() <= MAX_ARCHIVE_BYTES
            && self.name.len() <= 1024
            && self
                .tray_icon_file_name
                .as_ref()
                .is_none_or(|s| s.len() <= 255)
            && self.hash == archive_hash(zip)
            && scan(zip, self.tray_icon_file_name.as_deref(), drop).is_some()
    }
}

pub fn archive_hash(zip: &[u8]) -> [u8; 32] {
    Sha256::digest(zip).into()
}

fn word(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn dword(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn inflate(input: &[u8], size: usize) -> Option<Vec<u8>> {
    // One spare byte lets the decoder consume the final marker even when
    // the stream ends exactly at the declared length.
    let mut out = vec![0; size + 1];
    let mut decoder = Decompress::new(false);
    let status = decoder
        .decompress(input, &mut out, FlushDecompress::Finish)
        .ok()?;
    if status != Status::StreamEnd
        || decoder.total_in() != input.len() as u64
        || decoder.total_out() != size as u64
    {
        return None;
    }
    out.truncate(size);
    Some(out)
}

/// Read a single-disk ZIP using the central directory, including archives
/// whose local headers defer lengths and CRCs to data descriptors.
pub fn unpack(zip: &[u8], tray: Option<&str>) -> Option<Vec<Arc<Vec<u8>>>> {
    let mut files = Vec::new();
    scan(zip, tray, |bytes| files.push(Arc::new(bytes)))?;
    Some(files)
}

fn scan(zip: &[u8], tray: Option<&str>, mut visit: impl FnMut(Vec<u8>)) -> Option<()> {
    if zip.len() > MAX_ARCHIVE_BYTES {
        return None;
    }
    let last = zip.len().checked_sub(22)?;
    let end = (last.saturating_sub(u16::MAX as usize)..=last)
        .rev()
        .find(|&p| zip[p..].starts_with(b"PK\x05\x06") && word(zip, p + 20) == Some(last - p))?;
    let footer = &zip[end..];
    let count = word(footer, 10)?;
    let start = dword(footer, 16)? as usize;
    if dword(footer, 4)? != 0
        || word(footer, 8)? != count
        || count > MAX_ENTRIES
        || end.checked_sub(start)? != dword(footer, 12)? as usize
    {
        return None;
    }
    let mut directory = &zip[start..end];
    let mut found = false;
    let mut names = HashSet::new();
    let mut remaining = MAX_TOTAL;
    for _ in 0..count {
        let header = directory.get(..46)?;
        let flags = word(header, 8)?;
        let method = word(header, 10)?;
        let compressed = dword(header, 20)? as usize;
        let size = dword(header, 24)? as usize;
        let len = word(header, 28)?;
        let offset = dword(header, 42)? as usize;
        if !header.starts_with(b"PK\x01\x02")
            || flags & !0x80e != 0
            || word(header, 34)? != 0
            || !matches!(method, 0 | 8)
            || size > MAX_STICKER_BYTES
            || !(1..=255).contains(&len)
        {
            return None;
        }
        remaining = remaining.checked_sub(size)?;
        let name = std::str::from_utf8(directory.get(46..46 + len)?).ok()?;
        if name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
            || !names.insert(name)
        {
            return None;
        }
        directory = directory.get(46 + len + word(header, 30)? + word(header, 32)?..)?;
        let local = zip.get(offset..start)?;
        if !local.starts_with(b"PK\x03\x04")
            || word(local, 6)? != flags
            || word(local, 8)? != method
            || word(local, 26)? != len
            || local.get(30..30 + len)? != name.as_bytes()
            || (flags & 8 == 0 && local.get(14..26)? != &header[16..28])
        {
            return None;
        }
        let input = local
            .get(30 + len + word(local, 28)?..)?
            .get(..compressed)?;
        if !name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("webp"))
            || Some(name) == tray
        {
            continue;
        }
        let bytes = match method {
            0 if compressed == size => input.to_vec(),
            8 => inflate(input, size)?,
            _ => return None,
        };
        let mut crc = Crc::new();
        crc.update(&bytes);
        if crc.sum() != dword(header, 16)?
            || !bytes.starts_with(b"RIFF")
            || bytes.get(8..12)? != b"WEBP"
            || dword(&bytes, 4)? as usize != size - 8
        {
            return None;
        }
        visit(bytes);
        found = true;
    }
    (directory.is_empty() && found).then_some(())
}

#[cfg(test)]
mod tests;
