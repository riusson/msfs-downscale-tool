//! The one DDS dialect used between KTX2 and the pinned texconv: DX10, 2D, BC.
use crate::models::Dimensions;
use std::io::{self, Read, Seek, SeekFrom, Write};

pub(crate) const HEADER_BYTES: usize = 148;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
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
        let (dxgi, name, block) = match (vk, transfer) {
            (133, 1) => (71, "BC1_UNORM", 8),
            (133, 2) => (72, "BC1_UNORM_SRGB", 8),
            (137, 1) => (77, "BC3_UNORM", 16),
            (137, 2) => (78, "BC3_UNORM_SRGB", 16),
            (139, 1) => (80, "BC4_UNORM", 8),
            (142, 1) => (84, "BC5_SNORM", 16),
            (145, 1) => (98, "BC7_UNORM", 16),
            (145, 2) => (99, "BC7_UNORM_SRGB", 16),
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
}
