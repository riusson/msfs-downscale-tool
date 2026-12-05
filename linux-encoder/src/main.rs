//! Private CPU worker. The parent supplies a validated, single-level DX10 DDS.
use directxtex::{DDS_FLAGS, DXGI_FORMAT, ScratchImage, TEX_FILTER_FLAGS, TEX_THRESHOLD_DEFAULT};
use std::{error::Error, fs, io::Write};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let mut number = || {
        args.next()
            .ok_or("missing dimension or mip count")?
            .parse::<usize>()
            .map_err(Box::<dyn Error>::from)
    };
    let (width, height, count) = (number()?, number()?, number()?);
    let src = ScratchImage::load_dds(&fs::read("source.dds")?, DDS_FLAGS::empty(), None, None)
        .map_err(|e| format!("read canonical DDS: {e}"))?;
    let meta = *src.metadata();
    if width == 0
        || height == 0
        || width > meta.width
        || height > meta.height
        || count == 0
        || count > width.max(height).ilog2() as usize + 1
        || meta.mip_levels != 1
        || meta.array_size != 1
        || meta.depth != 1
    {
        return Err("invalid resize request for source surface".into());
    }

    // UNKNOWN selects the matching uncompressed type, including signed RG and sRGB.
    let mut image = src
        .decompress(DXGI_FORMAT::DXGI_FORMAT_UNKNOWN)
        .map_err(|e| format!("decompress {:?}: {e}", meta.format))?;
    drop(src);
    let filter =
        TEX_FILTER_FLAGS::TEX_FILTER_TRIANGLE | TEX_FILTER_FLAGS::TEX_FILTER_SEPARATE_ALPHA;
    if (width, height) != (meta.width, meta.height) {
        image = image
            .resize(width, height, filter)
            .map_err(|e| format!("resize to {width}x{height}: {e}"))?;
    }
    if count > 1 {
        image = image
            .generate_mip_maps(filter, count)
            .map_err(|e| format!("generate {count} mips: {e}"))?;
    }
    let compressed = image
        .compress(meta.format, Default::default(), TEX_THRESHOLD_DEFAULT)
        .map_err(|e| format!("compress {:?}: {e}", meta.format))?;
    drop(image);
    let mut output = *compressed.metadata();
    output.misc_flags2 = meta.misc_flags2;
    let dds = directxtex::save_dds(
        compressed.images(),
        &output,
        DDS_FLAGS::DDS_FLAGS_FORCE_DX10_EXT_MISC2,
    )?;
    fs::File::create_new("source_resized.dds")?.write_all(dds.buffer())?;
    Ok(())
}
