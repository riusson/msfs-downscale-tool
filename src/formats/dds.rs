//! Standalone block-compressed 2D DDS and the canonical DX10 converter bridge.
use crate::models::Dimensions;
use std::io::{self, Read, Seek, SeekFrom, Write};

pub(crate) const HEADER_BYTES: usize = 148;
const DDPF_ALPHAPREMULT: u32 = 0x8000;
const DDPF_SRGB: u32 = 0x4000_0000;
const DDPF_NORMAL: u32 = 0x8000_0000;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn check_resize_input_size(payload: u64) -> io::Result<()> {
    if payload > u64::from(u32::MAX) - HEADER_BYTES as u64 {
        return Err(invalid(
            "selected source mip plus its 148-byte DX10 header exceeds the 32-bit texconv input size limit",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) struct Surface {
    pub size: Dimensions,
    pub count: u32,
    dxgi: u32,
    pub name: &'static str,
    block: u64,
    alpha: u32,
}

impl Surface {
    pub fn new(
        vk: u32,
        transfer: u8,
        premult: bool,
        size: Dimensions,
        count: u32,
    ) -> io::Result<Self> {
        let dxgi = match (vk, transfer) {
            (133, 1) => 71,
            (133, 2) => 72,
            (137, 1) => 77,
            (137, 2) => 78,
            (139, 1) => 80,
            (142, 1) => 84,
            (145, 1) => 98,
            (145, 2) => 99,
            _ => {
                return Err(invalid(
                    "converter cannot preserve this format/transfer function",
                ));
            }
        };
        let alpha = match (vk, premult) {
            (139 | 142, true) => return Err(invalid("premultiplied flag on format without alpha")),
            (139 | 142, false) => 0,
            (_, true) => 2,
            (_, false) => 1,
        };
        Self::from_dxgi(dxgi, alpha, size, count)
    }

    fn from_dxgi(dxgi: u32, alpha: u32, size: Dimensions, count: u32) -> io::Result<Self> {
        let (name, block) = match dxgi {
            71 => ("BC1_UNORM", 8),
            72 => ("BC1_UNORM_SRGB", 8),
            77 => ("BC3_UNORM", 16),
            78 => ("BC3_UNORM_SRGB", 16),
            80 => ("BC4_UNORM", 8),
            84 => ("BC5_SNORM", 16),
            98 => ("BC7_UNORM", 16),
            99 => ("BC7_UNORM_SRGB", 16),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "unsupported DDS DXGI format",
                ));
            }
        };
        if size.width == 0
            || size.height == 0
            || count == 0
            || count > size.width.max(size.height).ilog2() + 1
        {
            return Err(invalid("invalid DDS dimensions or mip count"));
        }
        Ok(Self {
            size,
            count,
            dxgi,
            name,
            block,
            alpha,
        })
    }

    pub fn lengths(self) -> io::Result<Vec<u64>> {
        let longest = self.size.width.max(self.size.height);
        if self.size.width == 0
            || self.size.height == 0
            || self.count == 0
            || self.count > longest.ilog2() + 1
        {
            return Err(invalid("invalid DDS dimensions or mip count"));
        }
        (0..self.count)
            .map(|i| {
                let blocks = |n: u32| u64::from((n >> i).max(1).div_ceil(4));
                (blocks(self.size.width) * blocks(self.size.height))
                    .checked_mul(self.block)
                    .ok_or_else(|| invalid("DDS level exceeds file size limit"))
            })
            .collect()
    }

    fn header(self) -> io::Result<[u32; 37]> {
        let mut h = [0; 37];
        h[..8].copy_from_slice(&[
            u32::from_le_bytes(*b"DDS "),
            124,
            0xa1007,
            self.size.height,
            self.size.width,
            u32::try_from(self.lengths()?[0])
                .map_err(|_| invalid("DDS linear size exceeds 32 bits"))?,
            1,
            self.count,
        ]);
        h[19..22].copy_from_slice(&[32, 4, u32::from_le_bytes(*b"DX10")]);
        h[27] = if self.count > 1 { 0x401008 } else { 0x1000 };
        h[32..].copy_from_slice(&[self.dxgi, 3, 0, 1, self.alpha]);
        Ok(h)
    }

    pub fn write_header(self, out: &mut impl Write) -> io::Result<()> {
        for word in self.header()? {
            out.write_all(&word.to_le_bytes())?;
        }
        Ok(())
    }

    /// Validate against the requested surface before copying any converted blocks.
    pub fn validate(self, file: &mut (impl Read + Seek)) -> io::Result<Vec<u64>> {
        let end = file.seek(SeekFrom::End(0))?;
        file.rewind()?;
        let mut expected = self.header()?;
        let mut bytes = [0; HEADER_BYTES];
        file.read_exact(&mut bytes)?;
        let actual = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect::<Vec<_>>();
        // DirectXTex may mark an entirely opaque color image opaque. Separate
        // alpha filtering labels straight alpha CUSTOM without changing its samples.
        if self.alpha != 0 && (actual[36] == 3 || (self.alpha == 1 && actual[36] == 4)) {
            expected[36] = actual[36];
        }
        if actual[6] == 0 {
            expected[6] = 0;
        }
        if actual != expected {
            return Err(invalid(
                "converted DDS header differs from requested surface",
            ));
        }
        let lengths = self.lengths()?;
        if lengths
            .iter()
            .try_fold(HEADER_BYTES as u64, |sum, n| sum.checked_add(*n))
            != Some(end)
        {
            return Err(invalid("converted DDS mip payload extent differs"));
        }
        Ok(lengths)
    }
}

/// Keep the original header dialect and metadata. Only fields describing the
/// dimensions and mip chain change in an overlay.
pub(crate) struct Dds<R> {
    reader: R,
    header: Vec<u8>,
    nvtt_normal: bool,
    pub surface: Surface,
    pub lengths: Vec<u64>,
}

impl<R: Read + Seek> Dds<R> {
    pub fn read(reader: R) -> io::Result<Self> {
        Self::read_with_dimensions(reader, |_| {})
    }

    pub fn read_with_dimensions(
        mut reader: R,
        observe: impl FnOnce(Dimensions),
    ) -> io::Result<Self> {
        let end = reader.seek(SeekFrom::End(0))?;
        reader.rewind()?;
        if end < 128 {
            return Err(invalid("truncated DDS header"));
        }
        let mut header = vec![0; 128];
        reader.read_exact(&mut header)?;
        let word = |at| u32::from_le_bytes(std::array::from_fn(|i| header[at + i]));
        if &header[..4] != b"DDS " || word(4) != 124 || word(76) != 32 {
            return Err(invalid("invalid DDS header"));
        }
        let size = Dimensions {
            width: word(16),
            height: word(12),
        };
        let flags = word(8);
        let fourcc = &header[84..88];
        if flags & 0x6 == 0x6
            && size.width != 0
            && size.height != 0
            && (fourcc != b"DX10" || end >= HEADER_BYTES as u64)
        {
            observe(size);
        }
        let unsupported = |s| io::Error::new(io::ErrorKind::Unsupported, s);
        if word(112) != 0 || word(24) > 1 || word(8) & 0x800000 != 0 {
            return Err(unsupported(
                "DDS cubes, volumes and other non-2D surfaces are unsupported",
            ));
        }
        let count = word(28);
        if count == 0 && flags & 0x20000 != 0 {
            return Err(invalid("DDS mip flags disagree with mip count"));
        }
        // Some DDS writers omit the caps, pixel-format and mip-count flags.
        // Validate the format and the exact declared chain extent below.
        if flags & 0x6 != 0x6 {
            return Err(invalid("missing DDS width or height flag"));
        }
        let pixel_flags = word(80);
        // NVIDIA writers identify their private flags with reserved1[9].
        let nvtt_flags = match (&header[68..72], fourcc) {
            (b"NVTT", b"DXT1" | b"DXT5") => pixel_flags & (DDPF_SRGB | DDPF_NORMAL),
            (b"NVTT" | b"NVT3", b"DX10") => pixel_flags & DDPF_NORMAL,
            _ => 0,
        };
        let dx10_flags = if fourcc == b"DX10" {
            DDPF_ALPHAPREMULT
        } else {
            0
        };
        if !matches!(pixel_flags & !(nvtt_flags | dx10_flags), 4 | 5) {
            return Err(unsupported(
                "unsupported DDS pixel-format flags for a block-compressed surface",
            ));
        }
        let pitch_or_linear_size = word(20);
        // NVTT can use the FourCC bit-count field for a custom channel swizzle.
        let srgb_color = nvtt_flags == DDPF_SRGB && header[88..108] == [0; 20];
        let (dxgi, alpha) = match fourcc {
            b"DXT1" if srgb_color => (72, 0),
            b"DXT5" if srgb_color => (78, 0),
            b"DXT1" => (71, 0),
            b"DXT5" => (77, 0),
            b"ATI1" | b"BC4U" => (80, 0),
            b"BC5S" => (84, 0),
            b"DX10" => {
                if end < HEADER_BYTES as u64 {
                    return Err(invalid("truncated DDS DX10 header"));
                }
                header.resize(HEADER_BYTES, 0);
                reader.read_exact(&mut header[128..])?;
                let word = |at| u32::from_le_bytes(std::array::from_fn(|i| header[at + i]));
                if word(132) != 3 || word(136) != 0 || word(140) != 1 {
                    return Err(unsupported("only single 2D DDS surfaces are supported"));
                }
                if word(144) > 4 {
                    return Err(unsupported("unknown DDS alpha mode"));
                }
                if pixel_flags & DDPF_ALPHAPREMULT != 0 && word(144) != 2 {
                    return Err(invalid(
                        "DDS premultiplied flag disagrees with DX10 alpha mode",
                    ));
                }
                (word(128), word(144))
            }
            _ => return Err(unsupported("unsupported DDS FourCC")),
        };
        let surface = Surface::from_dxgi(dxgi, alpha, size, count.max(1))?;
        let lengths = surface.lengths()?;
        if flags & 8 != 0
            && (flags & 0x80000 != 0
                || u64::from(pitch_or_linear_size)
                    != u64::from(size.width.div_ceil(4)) * surface.block)
        {
            return Err(unsupported("nonstandard DDS row pitch is unsupported"));
        }
        // Writers such as Pillow can misstate DDSD_LINEARSIZE. Use the exact packed BC chain.
        if lengths
            .iter()
            .try_fold(header.len() as u64, |sum, n| sum.checked_add(*n))
            != Some(end)
        {
            return Err(invalid("DDS mip payload extent differs from file size"));
        }
        Ok(Self {
            reader,
            header,
            nvtt_normal: nvtt_flags & DDPF_NORMAL != 0,
            surface,
            lengths,
        })
    }

    fn seek_level(&mut self, level: u32) -> io::Result<()> {
        if level >= self.surface.count {
            return Err(invalid("DDS mip level outside chain"));
        }
        self.reader.seek(SeekFrom::Start(
            self.header.len() as u64 + self.lengths[..level as usize].iter().sum::<u64>(),
        ))?;
        Ok(())
    }

    pub fn resize_surface(&self, size: Dimensions, count: u32) -> io::Result<Surface> {
        let transform = &self.header[44..48];
        if matches!(transform, b"AEXP" | b"YCG1" | b"YCG2") {
            return Err(invalid(&format!(
                "cannot resize DDS with the {} color transform",
                String::from_utf8_lossy(transform)
            )));
        }
        if self.nvtt_normal {
            return Err(invalid("resizing an NVTT normal map is unsupported"));
        }
        if matches!(&self.header[84..88], b"DXT1" | b"DXT5") && matches!(self.surface.dxgi, 71 | 77)
        {
            return Err(invalid(
                "cannot resize legacy DXT1/DXT5 without unambiguous linear or sRGB color metadata (unknown transfer or custom channels)",
            ));
        }
        if matches!(self.surface.alpha, 2 | 4) {
            return Err(invalid(
                "resizing premultiplied or custom-alpha DDS is unsupported",
            ));
        }
        let alpha = match (self.surface.dxgi, self.surface.alpha) {
            (80 | 84, _) => 0, // BC4 and BC5 have no alpha channel.
            (_, 0) => 1,
            (_, mode) => mode,
        };
        Ok(Surface {
            size,
            count,
            alpha,
            ..self.surface
        })
    }

    fn output_header(&self, surface: Surface) -> io::Result<Vec<u8>> {
        let mut header = self.header.clone();
        let mut flags = u32::from_le_bytes(std::array::from_fn(|i| header[8 + i]));
        flags = (flags | 0x81007) & !(0x20000 | 8);
        let source_caps = u32::from_le_bytes(std::array::from_fn(|i| header[108 + i]));
        let mut caps = (source_caps | 0x1000) & !0x400008;
        if surface.count > 1 {
            flags |= 0x20000;
            caps |= 0x400008;
        }
        let linear = u32::try_from(surface.lengths()?[0])
            .map_err(|_| invalid("DDS top mip exceeds 32 bits"))?;
        for (at, value) in [
            (8, flags),
            (12, surface.size.height),
            (16, surface.size.width),
            (20, linear),
            (28, surface.count),
            (108, caps),
        ] {
            header[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        Ok(header)
    }

    fn level_size(&self, level: u32) -> Dimensions {
        super::mip_size(self.surface.size, level)
    }

    pub fn write_mip_tail(&mut self, level: u32, mut out: impl Write) -> io::Result<()> {
        self.seek_level(level)?;
        let surface = Surface {
            size: self.level_size(level),
            count: self.surface.count - level,
            ..self.surface
        };
        out.write_all(&self.output_header(surface)?)?;
        copy_exact(
            &mut self.reader,
            &mut out,
            self.lengths[level as usize..].iter().sum(),
        )
    }

    pub fn write_dds_input(&mut self, level: u32, mut out: impl Write) -> io::Result<()> {
        self.seek_level(level)?;
        check_resize_input_size(self.lengths[level as usize])?;
        self.resize_surface(self.level_size(level), 1)?
            .write_header(&mut out)?;
        copy_exact(&mut self.reader, &mut out, self.lengths[level as usize])
    }

    pub fn write_resized(
        &self,
        surface: Surface,
        dds: &mut (impl Read + Seek),
        mut out: impl Write,
    ) -> io::Result<()> {
        let lengths = surface.validate(dds)?;
        out.write_all(&self.output_header(surface)?)?;
        copy_exact(dds, &mut out, lengths.iter().sum())
    }

    pub fn verify(
        &mut self,
        mut output: Dds<impl Read + Seek>,
        action: &crate::models::TextureAction,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        use crate::models::TextureAction;
        let (target, count, retained_bytes) = match *action {
            TextureAction::RetainMipTail {
                first_level,
                target,
            } => {
                self.seek_level(first_level)?;
                if target != self.level_size(first_level) {
                    return Err(invalid("DDS retained dimensions differ from source"));
                }
                (
                    target,
                    self.surface.count - first_level,
                    self.lengths[first_level as usize..].iter().sum(),
                )
            }
            TextureAction::Resize {
                target,
                mip_count,
                source_level,
                retain_top,
            } => {
                let mut retained = 0;
                if retain_top {
                    self.seek_level(source_level)?;
                    if target != self.level_size(source_level) {
                        return Err(invalid("DDS retained dimensions differ from source"));
                    }
                    retained = self.lengths[source_level as usize];
                }
                (target, mip_count, retained)
            }
            _ => return Err(invalid("unexpected DDS replacement method")),
        };
        if self.output_header(Surface {
            size: target,
            count,
            ..self.surface
        })? != output.header
        {
            return Err(invalid(
                "DDS output format, dimensions, mip count or metadata differ",
            ));
        }
        if retained_bytes > 0 {
            let mut left = retained_bytes;
            let mut expected = [0; 8192];
            let mut actual = [0; 8192];
            while left != 0 {
                check()?;
                let n = left.min(actual.len() as u64) as usize;
                self.reader.read_exact(&mut expected[..n])?;
                output.reader.read_exact(&mut actual[..n])?;
                if expected[..n] != actual[..n] {
                    return Err(invalid("DDS retained mip differs from source"));
                }
                left -= n as u64;
            }
        }
        Ok(())
    }
}

fn copy_exact(reader: impl Read, out: &mut impl Write, length: u64) -> io::Result<()> {
    if io::copy(&mut reader.take(length), out)? != length {
        return Err(invalid("truncated DDS payload"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn dx10_mappings_and_exact_extents() {
        let size = Dimensions {
            width: 9,
            height: 5,
        };
        for (vk, transfer, dxgi, block) in [
            (133, 1, 71, 8),
            (133, 2, 72, 8),
            (137, 1, 77, 16),
            (137, 2, 78, 16),
            (139, 1, 80, 8),
            (142, 1, 84, 16),
            (145, 1, 98, 16),
            (145, 2, 99, 16),
        ] {
            let surface = Surface::new(vk, transfer, false, size, 3).unwrap();
            let mut dds = Vec::new();
            surface.write_header(&mut dds).unwrap();
            assert_eq!(dds[128], dxgi);
            dds.resize(148 + 8 * block, 0x55);
            let mut parsed = Dds::read(Cursor::new(&dds)).unwrap();
            let mut tail = Vec::new();
            parsed.write_mip_tail(1, &mut tail).unwrap();
            assert_eq!(&tail[128..148], &dds[128..148]);
            assert_eq!(&tail[148..], &dds[148 + 6 * block..]);
            assert_eq!(
                surface.validate(&mut Cursor::new(&dds)).unwrap(),
                [6 * block as u64, block as u64, block as u64]
            );
            for byte in [
                0, 4, 8, 12, 16, 20, 28, 80, 84, 88, 108, 112, 128, 132, 136, 140, 144,
            ] {
                let mut bad = dds.clone();
                bad[byte] ^= 0x80;
                assert!(
                    surface.validate(&mut Cursor::new(bad)).is_err(),
                    "header offset {byte}"
                );
            }
            assert!(
                surface
                    .validate(&mut Cursor::new(&dds[..dds.len() - 1]))
                    .is_err()
            );
            dds.push(0);
            assert!(surface.validate(&mut Cursor::new(dds)).is_err());
        }
        assert!(Surface::new(142, 2, false, size, 3).is_err());
        assert!(Surface::new(139, 1, true, size, 3).is_err());
    }

    #[test]
    fn source_linear_size_is_advisory_but_block_extent_and_converter_size_are_exact() {
        let mut bytes = crate::synthetic_dds::dx10(77, 1, 16, 8, 3);
        bytes[20..24].copy_from_slice(&((16u32 + 3) * 4).to_le_bytes()); // Pillow BC writer
        let mut parsed = Dds::read(Cursor::new(&bytes)).unwrap();
        assert_eq!(parsed.lengths, [128, 32, 16]);
        assert!(parsed.surface.validate(&mut Cursor::new(&bytes)).is_err());
        let mut tail = Vec::new();
        parsed.write_mip_tail(1, &mut tail).unwrap();
        assert_eq!(&tail[20..24], &32u32.to_le_bytes());
        assert_eq!(&tail[148..], &bytes[148 + 128..]);

        assert!(Dds::read(Cursor::new(&bytes[..bytes.len() - 1])).is_err());
        bytes.extend_from_slice(&[0; 16]);
        assert!(Dds::read(Cursor::new(bytes)).is_err());
    }

    #[test]
    fn explicit_row_pitch_must_be_unambiguous_and_tightly_packed() {
        let mut bytes = crate::synthetic_dds::texture(b"DXT5", 16, 8, 2);
        for (flags, pitch, supported) in [
            (0x2100fu32, 64u32, true), // one row of four BC3 blocks
            (0x2100f, 80, false),
            (0xa100f, 64, false), // both pitch and linear-size flags
        ] {
            bytes[8..12].copy_from_slice(&flags.to_le_bytes());
            bytes[20..24].copy_from_slice(&pitch.to_le_bytes());
            assert_eq!(Dds::read(Cursor::new(&bytes)).is_ok(), supported);
        }
    }

    #[test]
    fn missing_advisory_flags_do_not_hide_or_invent_mips() {
        let mut bytes = crate::synthetic_dds::texture(b"DXT5", 16, 8, 3);
        bytes[8..12].copy_from_slice(&0x6u32.to_le_bytes()); // only width and height
        bytes[108..112].fill(0);
        let mut parsed = Dds::read(Cursor::new(&bytes)).unwrap();
        for (level, flags, caps) in [(1, 0xa1007u32, 0x401008u32), (2, 0x81007, 0x1000)] {
            let mut out = Vec::new();
            parsed.write_mip_tail(level, &mut out).unwrap();
            assert_eq!(&out[8..12], &flags.to_le_bytes());
            assert_eq!(&out[108..112], &caps.to_le_bytes());
            assert_eq!(&out[28..32], &(3 - level).to_le_bytes());
            let tail_len = parsed.lengths[level as usize..].iter().sum::<u64>() as usize;
            assert_eq!(&out[128..], &bytes[bytes.len() - tail_len..]);
        }
        for count in [0u32, 2, 4] {
            bytes[28..32].copy_from_slice(&count.to_le_bytes());
            let err = Dds::read(Cursor::new(&bytes)).err().unwrap();
            assert!(err.to_string().contains("payload extent"), "{err}");
        }
    }

    #[test]
    fn nvtt_srgb_resize_requires_matching_dx10_blocks_and_restores_legacy_header() {
        use crate::synthetic_dds::{dx10, tag_nvtt, texture};
        for (fourcc, srgb_dxgi, flags) in [(b"DXT1", 72, 0x4000_0000), (b"DXT5", 78, 0x4000_0001)] {
            let mut source = texture(fourcc, 16, 8, 1);
            tag_nvtt(&mut source, flags);
            let mut parsed = Dds::read(Cursor::new(&source)).unwrap();
            let mut input = Vec::new();
            parsed.write_dds_input(0, &mut input).unwrap();
            assert_eq!(&input[84..88], b"DX10");
            assert_eq!(&input[128..132], &u32::to_le_bytes(srgb_dxgi));
            assert_eq!(&input[148..], &source[128..]);

            let target = parsed
                .resize_surface(
                    Dimensions {
                        width: 8,
                        height: 4,
                    },
                    1,
                )
                .unwrap();
            let mut out = Vec::new();
            let linear = dx10(srgb_dxgi - 1, 1, 8, 4, 1);
            assert!(
                parsed
                    .write_resized(target, &mut Cursor::new(linear), &mut out)
                    .is_err()
            );
            assert!(out.is_empty());
            let mut converted = dx10(srgb_dxgi, 1, 8, 4, 1);
            converted[148..].fill(0xa6);
            parsed
                .write_resized(target, &mut Cursor::new(&converted), &mut out)
                .unwrap();
            assert_eq!(&out[32..108], &source[32..108]);
            assert_eq!(&out[128..], &converted[148..]);
        }
    }

    #[test]
    fn nvtt_trim_preserves_tags_and_blocks_without_inferring_color() {
        use crate::synthetic_dds::{tag_nvtt, texture};
        for (extra_flags, swizzle, can_resize) in [
            (0, [0; 4], false),
            (0x4000_0000, [0; 4], true),
            (0x8000_0000, [0; 4], false),
            (0xc000_0001, [0; 4], false),
            (0x4000_0000, *b"A2D5", false),
        ] {
            let mut bytes = texture(b"DXT5", 16, 8, 3);
            tag_nvtt(&mut bytes, extra_flags);
            bytes[88..92].copy_from_slice(&swizzle);
            let mut parsed = Dds::read(Cursor::new(&bytes)).unwrap();
            assert_eq!(parsed.write_dds_input(0, io::sink()).is_ok(), can_resize);
            let mut out = Vec::new();
            parsed.write_mip_tail(1, &mut out).unwrap();
            assert_eq!(&out[32..108], &bytes[32..108]);
            assert_eq!(&out[128..], &bytes[128 + 8 * 16..]);
        }
    }

    #[test]
    fn nvtt_dx10_normals_retain_flags_dxgi_metadata_and_compressed_blocks() {
        use crate::synthetic_dds::{dx10, tag_nvtt};
        for dxgi in [71, 72, 77, 78, 80, 84, 98, 99] {
            let mut bytes = dx10(dxgi, 3, 16, 8, 3);
            tag_nvtt(&mut bytes, DDPF_NORMAL | 1);
            let mut parsed = Dds::read(Cursor::new(&bytes)).unwrap();
            assert!(parsed.write_dds_input(0, io::sink()).is_err());
            let mut tail = Vec::new();
            parsed.write_mip_tail(1, &mut tail).unwrap();
            assert_eq!(&tail[32..108], &bytes[32..108]);
            assert_eq!(&tail[128..148], &bytes[128..148]);
            assert_eq!(&tail[148..], &bytes[148 + parsed.lengths[0] as usize..]);
        }
    }

    #[test]
    fn nvtt_pixel_flags_require_the_signature_and_dialect_specific_mask() {
        use crate::synthetic_dds::{tag_nvtt, texture};
        for (signature, fourcc, flags) in [
            (b"NVT3", b"DXT1", 0x4000_0000),
            (b"NVTT", b"DXT5", 0x4000_0040),
            (b"NVTT", b"ATI1", 0x4000_0000),
            (b"    ", b"DX10", DDPF_NORMAL),
            (b"NVT3", b"DX10", DDPF_NORMAL | DDPF_SRGB),
            (b"NVTT", b"DXT5", DDPF_ALPHAPREMULT),
            (b"NVTT", b"DX10", DDPF_NORMAL | 0x40),
            (b"NVTT", b"DX10", DDPF_SRGB),
        ] {
            let mut bytes = if fourcc == b"DX10" {
                crate::synthetic_dds::dx10(98, 1, 16, 8, 1)
            } else {
                texture(fourcc, 16, 8, 1)
            };
            tag_nvtt(&mut bytes, flags);
            bytes[68..72].copy_from_slice(signature);
            assert_eq!(
                Dds::read(Cursor::new(bytes)).err().unwrap().kind(),
                io::ErrorKind::Unsupported
            );
        }
    }

    #[test]
    fn dx10_premultiplied_flag_requires_matching_alpha_mode() {
        for alpha in [0, 1, 3, 4, 5] {
            let mut bytes = crate::synthetic_dds::dx10(77, alpha, 8, 8, 2);
            bytes[80..84].copy_from_slice(&(4 | DDPF_ALPHAPREMULT).to_le_bytes());
            let err = Dds::read(Cursor::new(&bytes)).err().unwrap();
            assert!(err.to_string().contains("alpha mode"), "{err}");
        }
    }

    #[test]
    fn alpha_less_dx10_uses_unknown_scratch_alpha_and_restores_source_mode() {
        for dxgi in [80, 84] {
            for alpha in [1u32, 3] {
                let source = crate::synthetic_dds::dx10(dxgi, alpha, 16, 8, 1);
                let mut parsed = Dds::read(Cursor::new(&source)).unwrap();
                let mut input = Vec::new();
                parsed.write_dds_input(0, &mut input).unwrap();
                assert_eq!(&input[144..148], &0u32.to_le_bytes());
                let target = parsed
                    .resize_surface(
                        Dimensions {
                            width: 8,
                            height: 4,
                        },
                        1,
                    )
                    .unwrap();
                let converted = crate::synthetic_dds::dx10(dxgi, 0, 8, 4, 1);
                let mut out = Vec::new();
                parsed
                    .write_resized(target, &mut Cursor::new(&converted), &mut out)
                    .unwrap();
                assert_eq!(&out[128..148], &source[128..148]);
                assert_eq!(&out[148..], &converted[148..]);
            }
        }
    }

    #[test]
    fn source_parser_rejects_bad_extents_counts_and_topology() {
        let valid = crate::synthetic_dds::texture(b"DXT5", 9, 5, 3);
        for (offset, value, kind) in [
            (12, 0, io::ErrorKind::InvalidData),
            (28, 33, io::ErrorKind::InvalidData),
            (112, 0x200, io::ErrorKind::Unsupported),
        ] {
            let mut bad = valid.clone();
            bad[offset..offset + 4].copy_from_slice(&u32::to_le_bytes(value));
            assert_eq!(Dds::read(Cursor::new(bad)).err().unwrap().kind(), kind);
        }
        for end in [0, 127, 128, valid.len() - 1] {
            assert_eq!(
                Dds::read(Cursor::new(&valid[..end])).err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let mut dx10 = valid;
        dx10[84..88].copy_from_slice(b"DX10");
        dx10.splice(
            128..128,
            [98u32, 3, 0, 2, 0].into_iter().flat_map(u32::to_le_bytes),
        );
        assert_eq!(
            Dds::read(Cursor::new(dx10)).err().unwrap().kind(),
            io::ErrorKind::Unsupported
        );
    }
}
