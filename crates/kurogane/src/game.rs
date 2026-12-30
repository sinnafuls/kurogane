//! Reads what games keep in their files. Nothing here does I/O, and everything given to it is
//! untrusted, so each reader bounds what it takes.

pub(crate) mod config;
pub(crate) mod crash;
pub(crate) mod nbt;
pub(crate) mod players;
pub(crate) mod redact;
pub(crate) mod worlds;

use std::io::Read;

/// Unpacks gzip or zlib, or takes the data as it is. None when it is broken or past `max`.
pub(crate) fn unpacked(data: &[u8], max: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let limit = max as u64 + 1;
    match data {
        [0x1f, 0x8b, ..] => flate2::read::MultiGzDecoder::new(data)
            .take(limit)
            .read_to_end(&mut out),
        [0x78, 0x01 | 0x5e | 0x9c | 0xda, ..] => flate2::read::ZlibDecoder::new(data)
            .take(limit)
            .read_to_end(&mut out),
        _ => data.take(limit).read_to_end(&mut out),
    }
    .ok()?;
    (out.len() <= max).then_some(out)
}
