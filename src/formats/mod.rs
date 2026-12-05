//! Container readers and mip selection shared by preview, build and verification.
//! Mip levels are numbered from largest to smallest. Trimming retains a suffix
//! of the stored levels, so its compressed texture data needs no re-encoding.
pub(crate) mod dds;
pub mod ktx2;

use crate::models::Dimensions;

fn mip_size(base: Dimensions, level: u32) -> Dimensions {
    Dimensions {
        width: (base.width >> level).max(1),
        height: (base.height >> level).max(1),
    }
}

pub(crate) fn first_fitting_mip(
    base: Dimensions,
    count: u32,
    cap: u32,
) -> Option<(u32, Dimensions)> {
    (0..count).find_map(|level| {
        let size = mip_size(base, level);
        (size.width.max(size.height) <= cap).then_some((level, size))
    })
}
