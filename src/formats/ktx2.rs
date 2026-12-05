//! Plain 2D KTX2 with an explicit mip chain and a Khronos basic BC descriptor.

use super::{first_fitting_mip, mip_size};
use crate::formats::dds::Surface;
use crate::models::{Dimensions, Texture};
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom, Write};

const MAGIC: &[u8; 12] = b"\xabKTX 20\xbb\r\n\x1a\n";
const HEADER_SIZE: u32 = 80;
const ENTRY_SIZE: u32 = 24;
// Bound memory even for sparse files with plausible in-bounds KVD lengths.
const MAX_KVD_SIZE: u32 = 16 * 1024 * 1024;

const PLAIN_2D: &str = "expected a plain 2D BC texture (no depth, layers or cube faces)";
const SUPERCOMPRESSION: &str = "KTX2 supercompression and global data are unsupported";

fn invalid(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.into())
}

/// Why strict KTX2 inspection failed.
#[derive(Debug)]
pub enum Ktx2ReadError {
    /// The indexed container declares a feature or metadata size this reader
    /// does not support. Its contents have not been fully validated.
    Unsupported(String),
    /// A structural check failed.
    Malformed(String),
    /// A read or seek on the source failed.
    Io(io::Error),
}

impl fmt::Display for Ktx2ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message) | Self::Malformed(message) => f.write_str(message),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Ktx2ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Ktx2ReadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn malformed_io(error: io::Error) -> Ktx2ReadError {
    Ktx2ReadError::Malformed(error.to_string())
}

/// How the stored mip chain fits the requested dimension cap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapFit {
    Keep {
        dimensions: Dimensions,
    },
    RetainMipTail {
        first_level: u32,
        target: Dimensions,
    },
    ReencodingRequired {
        dimensions: Dimensions,
    },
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

fn mip_payload_bytes(texture: &Texture, level: u32) -> io::Result<u64> {
    if level >= texture.mip_count || level >= u32::BITS {
        return Err(invalid("BC mip index out of range"));
    }
    let size = mip_size(texture.dimensions, level);
    let blocks = u64::from(size.width.div_ceil(4)) * u64::from(size.height.div_ceil(4));
    blocks
        .checked_mul(u64::from(format(texture.vk_format)?.block_bytes))
        .ok_or_else(|| invalid("BC mip payload exceeds file size limit"))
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
    Ok(first_fitting_mip(
        texture.dimensions,
        texture.mip_count,
        cap,
    ))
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

fn validate_kvd(mut kvd: &[u8]) -> io::Result<bool> {
    let mut previous = "";
    let mut has_asobo_flags = false;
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
        has_asobo_flags |= key == "ASOBO_flags";
        let (padding, rest) = rest
            .split_at_checked(length.wrapping_neg() % 4)
            .ok_or_else(|| invalid("truncated KVD padding"))?;
        if padding.iter().any(|&b| b != 0) {
            return Err(invalid("nonzero KVD padding"));
        }
        kvd = rest;
    }
    Ok(has_asobo_flags)
}

struct Level {
    offset: u64,
    length: u64,
}

// Validate stored ranges without assuming a block format, topology or compression scheme.
fn read_level_index(
    source: &mut impl Read,
    count: u32,
    metadata_end: u64,
    file_size: u64,
    scheme: u32,
) -> Result<Vec<Level>, Ktx2ReadError> {
    let mut levels: Vec<Level> = Vec::with_capacity(count as usize);
    for index in 0..count {
        let mut entry = [0; ENTRY_SIZE as usize];
        source.read_exact(&mut entry)?;
        let level = Level {
            offset: long(&entry, 0),
            length: long(&entry, 8),
        };
        if scheme == 0 && long(&entry, 16) != level.length {
            return Err(Ktx2ReadError::Malformed(format!(
                "inconsistent uncompressed length at mip {index}"
            )));
        }
        if level.length == 0
            || level.offset < metadata_end
            || level.length > file_size.saturating_sub(level.offset)
        {
            return Err(Ktx2ReadError::Malformed(format!(
                "misplaced or truncated payload at mip {index}"
            )));
        }
        let end = level.offset + level.length;
        match levels.last() {
            None if end != file_size => {
                return Err(Ktx2ReadError::Malformed(
                    "unexpected trailing KTX2 data".into(),
                ));
            }
            Some(larger) if end > larger.offset => {
                return Err(Ktx2ReadError::Malformed(format!(
                    "out-of-order or overlapping mip {} and mip {index}",
                    index - 1
                )));
            }
            _ => levels.push(level),
        }
    }
    Ok(levels)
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
    has_asobo_flags: bool,
}

impl<R: Read + Seek> Ktx2<R> {
    /// Inspect the container without reading compressed payloads.
    pub fn read_classified(mut source: R) -> Result<Self, Ktx2ReadError> {
        let file_size = source.seek(SeekFrom::End(0))?;
        source.rewind()?;
        let mut header = [0; HEADER_SIZE as usize];
        if file_size < u64::from(HEADER_SIZE) {
            return Err(Ktx2ReadError::Malformed("truncated KTX2 header".into()));
        }
        source.read_exact(&mut header)?;
        if header[..12] != *MAGIC {
            return Err(Ktx2ReadError::Malformed("not a KTX2 identifier".into()));
        }
        let texture = Texture {
            vk_format: word(&header, 12),
            dimensions: Dimensions {
                width: word(&header, 20),
                height: word(&header, 24),
            },
            mip_count: word(&header, 40),
        };
        let format = format(texture.vk_format);
        let Dimensions { width, height } = texture.dimensions;
        let depth = word(&header, 28);
        let faces = word(&header, 36);
        let scheme = word(&header, 44);
        if width == 0 || (format.is_ok() && height == 0) {
            return Err(Ktx2ReadError::Malformed(
                "invalid KTX2 width or height".into(),
            ));
        }
        if !matches!(faces, 1 | 6)
            || (faces == 6 && (width != height || depth != 0))
            || (format.is_ok() && word(&header, 16) != 1)
        {
            return Err(Ktx2ReadError::Malformed(PLAIN_2D.into()));
        }
        // A zero count denotes one stored level for formats that permit generated mips.
        let count = texture.mip_count.max(1);
        if count > width.max(height).max(depth).ilog2() + 1
            || (format.is_ok() && texture.mip_count == 0)
        {
            return Err(Ktx2ReadError::Malformed(
                "invalid KTX2 mip count for base dimensions".into(),
            ));
        }
        let index_end = HEADER_SIZE + ENTRY_SIZE * count;
        if u64::from(index_end) > file_size {
            return Err(Ktx2ReadError::Malformed(
                "truncated KTX2 level index".into(),
            ));
        }
        let dfd_offset = word(&header, 48);
        let dfd_length = word(&header, 52);
        let kvd_offset = word(&header, 56);
        let kvd_length = word(&header, 60);
        if dfd_offset != index_end || dfd_length < 4 || !dfd_length.is_multiple_of(4) {
            return Err(Ktx2ReadError::Malformed(
                "invalid DFD offset or length".into(),
            ));
        }
        let dfd_end = u64::from(dfd_offset) + u64::from(dfd_length);
        if u64::from(kvd_offset) != (if kvd_length == 0 { 0 } else { dfd_end })
            || !kvd_length.is_multiple_of(4)
        {
            return Err(Ktx2ReadError::Malformed(
                "invalid DFD/KVD offset or KVD alignment".into(),
            ));
        }
        let mut metadata_end = dfd_end + u64::from(kvd_length);
        if metadata_end > file_size {
            return Err(Ktx2ReadError::Malformed(
                "truncated KTX2 DFD/KVD metadata".into(),
            ));
        }
        let global_offset = long(&header, 64);
        let global_length = long(&header, 72);
        if global_length != 0 || global_offset != 0 {
            if scheme == 0
                || global_length == 0
                || global_offset != metadata_end.next_multiple_of(8)
                || global_length > file_size.saturating_sub(global_offset)
            {
                return Err(Ktx2ReadError::Malformed(
                    "invalid supercompression global data range".into(),
                ));
            }
            metadata_end = global_offset + global_length;
        }

        let levels = read_level_index(&mut source, count, metadata_end, file_size, scheme)?;

        let format = format.map_err(|error| Ktx2ReadError::Unsupported(error.to_string()))?;
        if depth != 0 || word(&header, 32) != 0 || faces == 6 {
            return Err(Ktx2ReadError::Unsupported(PLAIN_2D.into()));
        }
        if scheme != 0 {
            return Err(Ktx2ReadError::Unsupported(SUPERCOMPRESSION.into()));
        }
        if dfd_length != 28 + 16 * format.channels.len() as u32 {
            return Err(Ktx2ReadError::Malformed(
                "unexpected DFD descriptor size".into(),
            ));
        }
        let block = u64::from(format.block_bytes);
        for (index, level) in levels.iter().enumerate() {
            if mip_payload_bytes(&texture, index as u32).ok() != Some(level.length) {
                return Err(Ktx2ReadError::Malformed(format!(
                    "incorrect BC payload length at mip {index}"
                )));
            }
        }
        // Every BC mip consists of whole blocks. Only the first physical mip
        // can need padding, and all retained payloads form one contiguous range.
        let minimum = metadata_end.next_multiple_of(block);
        let smallest = texture.mip_count - 1;
        let first_payload = levels[smallest as usize].offset;
        // Some 8-byte-block inputs have one extra zero block before the mip chain.
        if first_payload != minimum && !(block == 8 && first_payload == minimum + 8) {
            return Err(Ktx2ReadError::Malformed(format!(
                "misplaced payload at mip {smallest}"
            )));
        }
        let mut end = first_payload;
        for (index, level) in levels.iter().enumerate().rev() {
            if level.offset != end {
                return Err(Ktx2ReadError::Malformed(format!(
                    "misplaced or truncated payload at mip {index}"
                )));
            }
            end += level.length;
        }
        let mut dfd = vec![0; dfd_length as usize];
        source.read_exact(&mut dfd)?;
        validate_dfd(&dfd, &format).map_err(malformed_io)?;
        if kvd_length > MAX_KVD_SIZE {
            return Err(Ktx2ReadError::Unsupported(
                "KVD exceeds the reader's 16 MiB limit".into(),
            ));
        }
        let mut kvd = vec![0; kvd_length as usize];
        source.read_exact(&mut kvd)?;
        let has_asobo_flags = validate_kvd(&kvd).map_err(malformed_io)?;
        let mut padding = [0; 15];
        source.read_exact(&mut padding[..(first_payload - metadata_end) as usize])?;
        if padding != [0; 15] {
            return Err(Ktx2ReadError::Malformed("nonzero KTX2 mip padding".into()));
        }
        Ok(Self {
            source,
            texture,
            format,
            header,
            levels,
            dfd,
            kvd,
            has_asobo_flags,
        })
    }

    /// Like [`Self::read_classified`], reporting container errors as `InvalidData`.
    pub fn read(source: R) -> io::Result<Self> {
        Self::read_classified(source).map_err(|error| match error {
            Ktx2ReadError::Unsupported(message) | Ktx2ReadError::Malformed(message) => {
                invalid(message)
            }
            Ktx2ReadError::Io(error) => error,
        })
    }

    pub fn texture(&self) -> &Texture {
        &self.texture
    }

    pub(crate) fn has_asobo_flags(&self) -> bool {
        self.has_asobo_flags
    }

    pub(crate) fn surface(&self, size: Dimensions, count: u32) -> io::Result<Surface> {
        Surface::new(
            self.texture.vk_format,
            self.dfd[14],
            self.dfd[15] == 1,
            size,
            count,
        )
    }

    pub(crate) fn write_dds_input(&mut self, level: u32, mut out: impl Write) -> io::Result<()> {
        let length = self.payload_length(level)?;
        super::dds::check_resize_input_size(length)?;
        self.surface(mip_size(self.texture.dimensions, level), 1)?
            .write_header(&mut out)?;
        self.source
            .seek(SeekFrom::Start(self.levels[level as usize].offset))?;
        if io::copy(&mut (&mut self.source).take(length), &mut out)? != length {
            return Err(invalid("source mip truncated during DDS export"));
        }
        Ok(())
    }

    pub(crate) fn write_resized(
        &self,
        surface: Surface,
        dds: &mut (impl Read + Seek),
        mut out: impl Write,
    ) -> io::Result<()> {
        let lengths = surface.validate(dds)?;
        // validate leaves the cursor at the first block and checks this total against EOF.
        let mut end = dds.stream_position()? + lengths.iter().sum::<u64>();
        self.write_prefix(surface.size, &lengths, &mut out)?;
        for &length in lengths.iter().rev() {
            end -= length;
            dds.seek(SeekFrom::Start(end))?;
            if io::copy(&mut (&mut *dds).take(length), &mut out)? != length {
                return Err(invalid("truncated converted DDS"));
            }
        }
        out.flush()
    }

    pub(crate) fn verify_resize(
        &self,
        output: &Ktx2<impl Read + Seek>,
        target: Dimensions,
        count: u32,
    ) -> io::Result<()> {
        if output.texture.dimensions != target
            || output.texture.mip_count != count
            || output.texture.vk_format != self.texture.vk_format
            || self.dfd != output.dfd
            || self.kvd != output.kvd
        {
            return Err(invalid(
                "resized dimensions, mip count, format or metadata differ",
            ));
        }
        Ok(())
    }

    /// Stored compressed payload byte length at zero-based `level`.
    pub fn payload_length(&self, level: u32) -> io::Result<u64> {
        self.levels
            .get(level as usize)
            .map(|entry| entry.length)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("mip level {level} outside stored chain"),
                )
            })
    }

    /// Sum of validated stored payload lengths over all levels. Not file size, not VRAM.
    pub fn total_payload_bytes(&self) -> u64 {
        self.levels.iter().map(|entry| entry.length).sum()
    }

    /// Compare parsed levels by logical index, independently of writer offsets and padding.
    pub(crate) fn verify_retained(
        &mut self,
        output: &mut Ktx2<impl Read + Seek>,
        first: u32,
        target: Dimensions,
        generated_chain: Option<u32>,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let tail = self
            .levels
            .get(first as usize..)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("first mip outside stored chain"))?;
        if self.texture.vk_format != output.texture.vk_format {
            return Err(invalid("vkFormat differs from source"));
        }
        if target != output.texture.dimensions || target != mip_size(self.texture.dimensions, first)
        {
            return Err(invalid("retained dimensions differ from plan or source"));
        }
        if let Some(count) = generated_chain {
            if tail.len() != 1 || output.texture.mip_count != count {
                return Err(invalid("generated mip count differs from plan"));
            }
        } else if tail.len() != output.levels.len() {
            return Err(invalid("retained mip count differs from source tail"));
        }
        if self.dfd != output.dfd {
            return Err(invalid("DFD differs from source"));
        }
        if self.kvd != output.kvd {
            return Err(invalid("KVD differs from source"));
        }
        let mut expected = [0; 8192];
        let mut actual = [0; 8192];
        for (index, (src, dst)) in tail.iter().zip(&output.levels).enumerate() {
            if src.length != dst.length {
                return Err(invalid(format!("mip {index} length differs")));
            }
            self.source.seek(SeekFrom::Start(src.offset))?;
            output.source.seek(SeekFrom::Start(dst.offset))?;
            let mut left = src.length;
            while left != 0 {
                check()?;
                let n = left.min(actual.len() as u64) as usize;
                self.source.read_exact(&mut expected[..n])?;
                output.source.read_exact(&mut actual[..n])?;
                if expected[..n] != actual[..n] {
                    return Err(invalid(format!(
                        "mip {index} differs from source mip {}",
                        first as usize + index
                    )));
                }
                left -= n as u64;
            }
        }
        Ok(())
    }

    /// Choose the largest stored mip fitting a positive cap on both axes.
    pub fn fit_cap(&self, cap: u32) -> io::Result<CapFit> {
        Ok(match first_level_for_cap(&self.texture, cap)? {
            Some((0, dimensions)) => CapFit::Keep { dimensions },
            Some((first_level, target)) => CapFit::RetainMipTail {
                first_level,
                target,
            },
            None => CapFit::ReencodingRequired {
                dimensions: self.texture.dimensions,
            },
        })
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
        let target = mip_size(self.texture.dimensions, first_level);
        let lengths: Vec<_> = levels.iter().map(|l| l.length).collect();
        self.write_prefix(target, &lengths, &mut out)?;
        let source_start = levels[levels.len() - 1].offset;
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

    fn write_prefix(
        &self,
        target: Dimensions,
        lengths: &[u64],
        out: &mut impl Write,
    ) -> io::Result<()> {
        let count = lengths.len() as u32;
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
        let mut offset = lengths
            .iter()
            .try_fold(first_payload, |sum, n| sum.checked_add(*n))
            .ok_or_else(|| invalid("KTX2 output extent overflow"))?;
        for &length in lengths {
            offset -= length;
            out.write_all(&offset.to_le_bytes())?;
            out.write_all(&length.to_le_bytes())?;
            out.write_all(&length.to_le_bytes())?;
        }
        out.write_all(&self.dfd)?;
        out.write_all(&self.kvd)?;
        out.write_all(&[0; 15][..(first_payload - metadata_end) as usize])
    }
}

#[cfg(test)]
mod tests;
