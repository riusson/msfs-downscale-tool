//! Plain 2D KTX2 with an explicit mip chain and a Khronos basic BC descriptor.

use crate::models::{Dimensions, Texture};
use std::io::{self, Read, Seek, SeekFrom, Write};

const MAGIC: &[u8; 12] = b"\xabKTX 20\xbb\r\n\x1a\n";
const HEADER_SIZE: u32 = 80;
const ENTRY_SIZE: u32 = 24;
// Bound memory even for sparse files with plausible in-bounds KVD lengths.
const MAX_KVD_SIZE: u32 = 16 * 1024 * 1024;

fn invalid(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.into())
}

struct Format {
    model: u8,
    block_bytes: u8,
    // DFD channel IDs, including the signed qualifier for BC5 SNORM.
    channels: &'static [u8],
}

fn format(vk_format: u32) -> io::Result<Format> {
    let (model, block_bytes, channels): (_, _, &[u8]) = match vk_format {
        133 => (128, 8, &[1]),           // BC1 RGBA UNORM
        137 => (130, 16, &[15, 0]),      // BC3 UNORM
        139 => (131, 8, &[0]),           // BC4 UNORM
        142 => (132, 16, &[0x40, 0x41]), // BC5 SNORM
        145 => (134, 16, &[0]),          // BC7 UNORM
        _ => return Err(invalid(format!("unsupported Vulkan format {vk_format}"))),
    };
    Ok(Format {
        model,
        block_bytes,
        channels,
    })
}

fn validate_chain(texture: &Texture) -> io::Result<()> {
    let Dimensions { width, height } = texture.dimensions;
    if width == 0 || height == 0 {
        return Err(invalid("KTX2 requires nonzero width and height"));
    }
    if texture.mip_count == 0 || texture.mip_count > width.max(height).ilog2() + 1 {
        return Err(invalid("invalid BC mip count for base dimensions"));
    }
    Ok(())
}

fn mip_size(base: Dimensions, level: u32) -> Dimensions {
    Dimensions {
        width: (base.width >> level).max(1),
        height: (base.height >> level).max(1),
    }
}

/// Plan from a raw header. Level zero means keep the original dimensions;
/// `None` means even the last stored mip exceeds the cap. This does not
/// validate the underlying container; use [`Ktx2::read`] before building.
pub fn first_level_for_cap(texture: &Texture, cap: u32) -> io::Result<Option<(u32, Dimensions)>> {
    format(texture.vk_format)?;
    validate_chain(texture)?;
    if cap == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "zero dimension cap",
        ));
    }
    Ok((0..texture.mip_count).find_map(|level| {
        let size = mip_size(texture.dimensions, level);
        (size.width.max(size.height) <= cap).then_some((level, size))
    }))
}

// Callers use fixed header/entry offsets or a length-checked metadata record.
fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(std::array::from_fn(|i| bytes[at + i]))
}

fn long(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(std::array::from_fn(|i| bytes[at + i]))
}

fn validate_dfd(dfd: &[u8], format: &Format) -> io::Result<()> {
    // The reader has already checked the exact length (28 + 16 per sample).
    let block_size = dfd.len() as u32 - 4;
    if word(dfd, 0) != dfd.len() as u32
        || word(dfd, 4) != 0
        || word(dfd, 8) != (block_size << 16 | 2)
    {
        return Err(invalid("expected one Khronos basic DFD version 2 block"));
    }
    if dfd[12] != format.model
        || dfd[16..20] != [3, 3, 0, 0]
        || dfd[20] != format.block_bytes
        || dfd[21..28] != [0; 7]
    {
        return Err(invalid("DFD model or texel block disagrees with vkFormat"));
    }
    // Known KHR_DF primaries, transfer functions and alpha flags.
    if dfd[13] > 11 || dfd[14] > 19 || dfd[15] > 1 {
        return Err(invalid("unknown DFD primaries, transfer function or flags"));
    }
    let bits = 8 * format.block_bytes / format.channels.len() as u8;
    let (samples, _) = dfd[28..].as_chunks::<16>();
    for (i, (&channel, sample)) in format.channels.iter().zip(samples).enumerate() {
        let (lower, upper) = if channel & 0x40 == 0 {
            (0, u32::MAX)
        } else {
            (0x80000000, 0x7fffffff)
        };
        // BC3 has a separate alpha sample. It stays linear under a nonlinear transfer.
        let linear = if dfd[14] > 1 && channel == 15 {
            0x10
        } else {
            0
        };
        if u16::from_le_bytes([sample[0], sample[1]]) != i as u16 * u16::from(bits)
            || sample[2] != bits - 1
            || sample[3] != channel | linear
            || word(sample, 4) != 0
            || word(sample, 8) != lower
            || word(sample, 12) != upper
        {
            return Err(invalid(format!("DFD sample {i} disagrees with vkFormat")));
        }
    }
    Ok(())
}

fn validate_kvd(mut kvd: &[u8]) -> io::Result<()> {
    let mut previous = "";
    while !kvd.is_empty() {
        let (length, rest) = kvd
            .split_at_checked(4)
            .ok_or_else(|| invalid("truncated KVD length"))?;
        let length = word(length, 0) as usize;
        let (record, rest) = rest
            .split_at_checked(length)
            .ok_or_else(|| invalid("truncated KVD record"))?;
        let end = record
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| invalid("unterminated KVD key"))?;
        let key =
            std::str::from_utf8(&record[..end]).map_err(|_| invalid("invalid UTF-8 KVD key"))?;
        if key <= previous || key.starts_with('\u{feff}') {
            return Err(invalid(
                "empty, duplicate, unsorted or BOM-prefixed KVD key",
            ));
        }
        if key == "KTXorientation" && !matches!(&record[end + 1..], [b'r' | b'l', b'd' | b'u', 0]) {
            return Err(invalid("invalid 2D KTXorientation value"));
        }
        previous = key;
        let (padding, rest) = rest
            .split_at_checked(length.wrapping_neg() % 4)
            .ok_or_else(|| invalid("truncated KVD padding"))?;
        if padding.iter().any(|&b| b != 0) {
            return Err(invalid("nonzero KVD padding"));
        }
        kvd = rest;
    }
    Ok(())
}

struct Level {
    offset: u64,
    length: u64,
}

/// A validated index bound to its source stream. Read-only metadata is held in
/// memory (KVD limited to 16 MiB); compressed image data stays in the source.
pub struct Ktx2<R> {
    source: R,
    texture: Texture,
    format: Format,
    header: [u8; HEADER_SIZE as usize],
    levels: Vec<Level>,
    dfd: Vec<u8>,
    kvd: Vec<u8>,
}

impl<R: Read + Seek> Ktx2<R> {
    pub fn read(mut source: R) -> io::Result<Self> {
        let file_size = source.seek(SeekFrom::End(0))?;
        source.rewind()?;
        let mut header = [0; HEADER_SIZE as usize];
        if file_size < u64::from(HEADER_SIZE) {
            return Err(invalid("truncated KTX2 header"));
        }
        source.read_exact(&mut header)?;
        if header[..12] != *MAGIC {
            return Err(invalid("not a KTX2 identifier"));
        }
        let texture = Texture {
            vk_format: word(&header, 12),
            dimensions: Dimensions {
                width: word(&header, 20),
                height: word(&header, 24),
            },
            mip_count: word(&header, 40),
        };
        let format = format(texture.vk_format)?;
        if word(&header, 16) != 1
            || word(&header, 28) != 0
            || word(&header, 32) != 0
            || word(&header, 36) != 1
        {
            return Err(invalid(
                "expected a plain 2D BC texture (no depth, layers or cube faces)",
            ));
        }
        if word(&header, 44) != 0 || header[64..80] != [0; 16] {
            return Err(invalid(
                "KTX2 supercompression and global data are unsupported",
            ));
        }
        validate_chain(&texture)?;
        let index_end = HEADER_SIZE + ENTRY_SIZE * texture.mip_count;
        if u64::from(index_end) > file_size {
            return Err(invalid("truncated KTX2 level index"));
        }
        let dfd_offset = word(&header, 48);
        let dfd_length = word(&header, 52);
        let kvd_offset = word(&header, 56);
        let kvd_length = word(&header, 60);
        if dfd_offset != index_end || dfd_length != 28 + 16 * format.channels.len() as u32 {
            return Err(invalid("invalid DFD offset or unsupported descriptor size"));
        }
        let dfd_end = dfd_offset + dfd_length;
        if kvd_offset != (if kvd_length == 0 { 0 } else { dfd_end })
            || !kvd_length.is_multiple_of(4)
            || kvd_length > MAX_KVD_SIZE
        {
            return Err(invalid(
                "invalid KVD offset, alignment or size (16 MiB limit)",
            ));
        }
        let metadata_end = u64::from(dfd_end) + u64::from(kvd_length);
        if metadata_end > file_size {
            return Err(invalid("truncated KTX2 metadata"));
        }

        let block = u64::from(format.block_bytes);
        let mut levels = Vec::with_capacity(texture.mip_count as usize);
        for index in 0..texture.mip_count {
            let mut entry = [0; ENTRY_SIZE as usize];
            source.read_exact(&mut entry)?;
            let level = Level {
                offset: long(&entry, 0),
                length: long(&entry, 8),
            };
            let size = mip_size(texture.dimensions, index);
            let blocks = u64::from(size.width.div_ceil(4)) * u64::from(size.height.div_ceil(4));
            if blocks.checked_mul(block) != Some(level.length) || long(&entry, 16) != level.length {
                return Err(invalid(format!(
                    "incorrect BC payload length at mip {index}"
                )));
            }
            levels.push(level);
        }
        // Every BC mip consists of whole blocks. Only the first physical mip
        // can need padding, and all retained payloads form one contiguous range.
        let minimum = metadata_end.next_multiple_of(block);
        let smallest = texture.mip_count - 1;
        let first_payload = levels[smallest as usize].offset;
        // Some 8-byte-block inputs have one extra zero block before the mip chain.
        if first_payload != minimum && !(block == 8 && first_payload == minimum + 8) {
            return Err(invalid(format!("misplaced payload at mip {smallest}")));
        }
        let mut end = first_payload;
        for (index, level) in levels.iter().enumerate().rev() {
            if level.offset != end || level.length > file_size.saturating_sub(end) {
                return Err(invalid(format!(
                    "misplaced or truncated payload at mip {index}"
                )));
            }
            end += level.length;
        }
        if end != file_size {
            return Err(invalid("unexpected trailing KTX2 data"));
        }
        let mut dfd = vec![0; dfd_length as usize];
        source.read_exact(&mut dfd)?;
        validate_dfd(&dfd, &format)?;
        let mut kvd = vec![0; kvd_length as usize];
        source.read_exact(&mut kvd)?;
        validate_kvd(&kvd)?;
        let mut padding = [0; 15];
        source.read_exact(&mut padding[..(first_payload - metadata_end) as usize])?;
        if padding != [0; 15] {
            return Err(invalid("nonzero KTX2 mip padding"));
        }
        Ok(Self {
            source,
            texture,
            format,
            header,
            levels,
            dfd,
            kvd,
        })
    }

    pub fn texture(&self) -> &Texture {
        &self.texture
    }

    /// Write a new container starting at `first_level` to an empty destination.
    /// The caller owns staging/cleanup on failure and source fingerprint checks.
    pub fn write_mip_tail(&mut self, first_level: u32, mut out: impl Write) -> io::Result<()> {
        if first_level >= self.texture.mip_count {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "first mip outside stored chain",
            ));
        }
        let levels = &self.levels[first_level as usize..];
        let count = self.texture.mip_count - first_level;
        let target = mip_size(self.texture.dimensions, first_level);
        let dfd_offset = HEADER_SIZE + count * ENTRY_SIZE;
        let dfd_end = dfd_offset + self.dfd.len() as u32;
        let kvd_offset = if self.kvd.is_empty() { 0 } else { dfd_end };
        let metadata_end = u64::from(dfd_end) + self.kvd.len() as u64;
        let first_payload = metadata_end.next_multiple_of(u64::from(self.format.block_bytes));

        let mut header = self.header;
        for (at, value) in [
            (20, target.width),
            (24, target.height),
            (40, count),
            (48, dfd_offset),
            (56, kvd_offset),
        ] {
            header[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        out.write_all(&header)?;
        let source_start = levels[levels.len() - 1].offset;
        for level in levels {
            let offset = first_payload + (level.offset - source_start);
            out.write_all(&offset.to_le_bytes())?;
            out.write_all(&level.length.to_le_bytes())?;
            out.write_all(&level.length.to_le_bytes())?;
        }
        out.write_all(&self.dfd)?;
        out.write_all(&self.kvd)?;
        out.write_all(&[0; 15][..(first_payload - metadata_end) as usize])?;
        let length = levels[0].offset + levels[0].length - source_start;
        self.source.seek(SeekFrom::Start(source_start))?;
        if io::copy(&mut (&mut self.source).take(length), &mut out)? != length {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "source mip tail truncated during copy",
            ));
        }
        out.flush()
    }
}

#[cfg(test)]
mod tests;
