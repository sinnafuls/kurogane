//! Minecraft's NBT, big-endian. Byte, int and long arrays are read past and not kept.

/// Unpacked. Player and level files are a few hundred kilobytes at most.
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_TAGS: usize = 200_000;

#[derive(Debug, PartialEq)]
pub enum Tag {
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<Tag>),
    Compound(Vec<(String, Tag)>),
    /// An array.
    Other,
}

impl Tag {
    pub fn get(&self, name: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(entries) => entries.iter().find(|(n, _)| n == name).map(|(_, t)| t),
            _ => None,
        }
    }

    pub fn int(&self) -> Option<i64> {
        match self {
            Tag::Int(value) => Some(*value),
            _ => None,
        }
    }

    pub fn number(&self) -> Option<f64> {
        match self {
            #[allow(clippy::cast_precision_loss)]
            Tag::Int(value) => Some(*value as f64),
            Tag::Float(value) => Some(*value).filter(|v| v.is_finite()),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Tag::Text(value) => Some(value),
            _ => None,
        }
    }

    pub fn list(&self) -> &[Tag] {
        match self {
            Tag::List(items) => items,
            _ => &[],
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    tags: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.data.split_at_checked(count)?;
        self.data = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn byte(&mut self) -> Option<u8> {
        self.array::<1>().map(|[b]| b)
    }

    /// The count of an array or a list.
    fn count(&mut self) -> Option<usize> {
        usize::try_from(i32::from_be_bytes(self.array()?).max(0)).ok()
    }

    /// Modified UTF-8, which differs from UTF-8 only in what names never hold.
    fn string(&mut self) -> Option<String> {
        let length = u16::from_be_bytes(self.array()?);
        Some(String::from_utf8_lossy(self.take(length.into())?).into_owned())
    }

    fn payload(&mut self, kind: u8, depth: usize) -> Option<Tag> {
        self.tags += 1;
        if depth > MAX_DEPTH || self.tags > MAX_TAGS {
            return None;
        }
        Some(match kind {
            1 => Tag::Int(i8::from_be_bytes(self.array()?).into()),
            2 => Tag::Int(i16::from_be_bytes(self.array()?).into()),
            3 => Tag::Int(i32::from_be_bytes(self.array()?).into()),
            4 => Tag::Int(i64::from_be_bytes(self.array()?)),
            5 => Tag::Float(f32::from_be_bytes(self.array()?).into()),
            6 => Tag::Float(f64::from_be_bytes(self.array()?)),
            8 => Tag::Text(self.string()?),
            9 => {
                let kind = self.byte()?;
                let count = self.count()?;
                if kind == 0 && count > 0 {
                    return None;
                }
                let mut items = Vec::new();
                for _ in 0..count {
                    items.push(self.payload(kind, depth + 1)?);
                }
                Tag::List(items)
            }
            10 => {
                let mut entries = Vec::new();
                loop {
                    let kind = self.byte()?;
                    if kind == 0 {
                        break;
                    }
                    let name = self.string()?;
                    entries.push((name, self.payload(kind, depth + 1)?));
                }
                Tag::Compound(entries)
            }
            7 | 11 | 12 => {
                let size = match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let count = self.count()?;
                self.take(count.checked_mul(size)?)?;
                Tag::Other
            }
            _ => return None,
        })
    }
}

/// The root compound of a file, gzip, zlib or raw.
pub fn read(file: &[u8]) -> Option<Tag> {
    let data = super::unpacked(file, MAX_BYTES)?;
    let mut reader = Reader {
        data: &data,
        tags: 0,
    };
    if reader.byte()? != 10 {
        return None;
    }
    reader.string()?;
    reader.payload(10, 0)
}

#[cfg(test)]
mod tests {
    use super::{Tag, read};

    #[test]
    fn reads_what_a_server_wrote_and_refuses_what_is_broken() {
        let file = include_bytes!("testdata/java1211/level.dat");
        let level = read(file).expect("level.dat");
        let version = level.get("Data").and_then(|d| d.get("Version"));
        assert_eq!(
            version.and_then(|v| v.get("Name")).and_then(Tag::text),
            Some("1.21.1")
        );
        assert_eq!(read(&file[..file.len() / 2]), None);
        assert_eq!(read(b"not nbt"), None);
        // A list that names far more than the file holds.
        assert_eq!(read(b"\x0a\0\0\x09\0\x01l\x03\x7f\xff\xff\xff"), None);
        // Nested past the limit.
        let deep = [b"\x0a\0\0".to_vec(), b"\x0a\0\0".repeat(100)].concat();
        assert_eq!(read(&deep), None);
    }
}
