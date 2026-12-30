use super::*;
use flate2::{Compression, write::DeflateEncoder};
use std::io::Write;
use wacore::sticker_pack::{StickerInput, create_sticker_pack_zip};

const WEBP: &[u8] = b"RIFF\x0c\0\0\0WEBPVP8L\0\0\0\0";

#[test]
fn accepts_sender_archive_and_omits_the_tray_icon() {
    let zip = create_sticker_pack_zip("pack", &[StickerInput::new(WEBP)], WEBP).unwrap();
    let entries = unpack(&zip.zip_bytes, Some(&zip.tray_icon_file_name)).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].as_slice(), WEBP);
    for i in 0..zip.zip_bytes.len() {
        assert!(unpack(&zip.zip_bytes[..i], None).is_none());
    }
}

fn deflated(count: usize, size: usize) -> Vec<u8> {
    let mut raw = WEBP.to_vec();
    raw.resize(size, 0);
    raw[4..8].copy_from_slice(&((size - 8) as u32).to_le_bytes());
    let mut crc = flate2::Crc::new();
    crc.update(&raw);
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw).unwrap();
    let data = enc.finish().unwrap();
    let mut zip = Vec::new();
    let mut directory = Vec::new();
    for i in 0..count {
        let name = format!("{i}.webp");
        let mut header = vec![20, 0, 0, 0, 8, 0, 0, 0, 0, 0];
        header.extend(crc.sum().to_le_bytes());
        header.extend((data.len() as u32).to_le_bytes());
        header.extend((size as u32).to_le_bytes());
        header.extend((name.len() as u16).to_le_bytes());
        header.extend([0; 2]);
        directory.extend(b"PK\x01\x02\x14\0");
        directory.extend(&header);
        directory.extend([0; 10]);
        directory.extend((zip.len() as u32).to_le_bytes());
        directory.extend(name.as_bytes());
        zip.extend(b"PK\x03\x04");
        zip.extend(header);
        zip.extend(name.as_bytes());
        zip.extend(&data);
    }
    let start = zip.len();
    zip.extend(&directory);
    zip.extend(b"PK\x05\x06\0\0\0\0");
    zip.extend((count as u16).to_le_bytes().repeat(2));
    zip.extend((directory.len() as u32).to_le_bytes());
    zip.extend((start as u32).to_le_bytes());
    zip.extend([0; 2]);
    zip
}

#[test]
fn deflate_limits_include_every_entry() {
    assert_eq!(unpack(&deflated(64, 100), None).unwrap().len(), 64);
    assert!(unpack(&deflated(65, 100), None).is_none());
    assert!(unpack(&deflated(1, MAX_STICKER_BYTES + 1), None).is_none());
    assert!(unpack(&deflated(12, MAX_STICKER_BYTES), None).is_some());
    assert!(unpack(&deflated(13, MAX_STICKER_BYTES), None).is_none());
}

#[test]
fn rejects_corruption_invalid_names_and_forged_sizes() {
    let zip = deflated(1, 4096);
    let central = zip.len() - 22 - 46 - 6;
    for (local_offset, directory_offset) in [(6, 8), (8, 10), (14, 16), (22, 24), (30, 46)] {
        let mut invalid = zip.clone();
        invalid[local_offset] ^= 1;
        assert!(unpack(&invalid, None).is_none());
        invalid[central + directory_offset] ^= 1;
        if local_offset == 30 {
            invalid[30] = b'/';
            invalid[central + 46] = b'/';
        }
        assert!(unpack(&invalid, None).is_none());
    }
    let mut forged = zip;
    forged[central + 42..central + 46].fill(255);
    assert!(unpack(&forged, None).is_none());
}

#[test]
fn streaming_zip_accepts_a_trailing_descriptor_and_comment() {
    let mut zip = deflated(1, 4096);
    let central = zip.len() - 22 - 46 - 6;
    let mut descriptor = b"PK\x07\x08".to_vec();
    descriptor.extend_from_slice(&zip[14..26]);
    zip[6] = 8;
    zip[14..26].fill(0);
    zip[central + 8] = 8;
    let end = zip.len();
    zip[end - 6..end - 2].copy_from_slice(&((central + descriptor.len()) as u32).to_le_bytes());
    zip.splice(central..central, descriptor);
    let length = zip.len();
    zip[length - 2] = 2;
    zip.extend(b"ok");
    assert_eq!(unpack(&zip, None).unwrap()[0].len(), 4096);
}
