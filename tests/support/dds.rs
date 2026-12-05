/// Synthetic legacy DDS with a different block pattern at each mip level.
pub fn texture(code: &[u8; 4], width: u32, height: u32, count: u32) -> Vec<u8> {
    let block = match code {
        b"DXT1" | b"ATI1" | b"BC4U" => 8,
        b"DXT3" | b"DXT5" | b"BC5S" => 16,
        _ => panic!("unknown fixture FourCC {code:?}"),
    };
    let length = |level: u32| {
        (width >> level).max(1).div_ceil(4) * (height >> level).max(1).div_ceil(4) * block
    };
    let mut words = [0u32; 32];
    words[..8].copy_from_slice(&[
        u32::from_le_bytes(*b"DDS "),
        124,
        0xa1007,
        height,
        width,
        length(0),
        0,
        count,
    ]);
    words[19..22].copy_from_slice(&[32, 4, u32::from_le_bytes(*code)]);
    words[27] = if count > 1 { 0x401008 } else { 0x1000 };
    let mut bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    for level in 0..count {
        bytes.resize(bytes.len() + length(level) as usize, 0x40 + level as u8);
    }
    bytes
}

#[allow(dead_code)] // Each integration test compiles this module independently.
pub fn tag_nvtt(bytes: &mut [u8], extra_pixel_flags: u32) {
    bytes[68..72].copy_from_slice(b"NVTT");
    bytes[80..84].copy_from_slice(&(4 | extra_pixel_flags).to_le_bytes());
}

/// Add an explicit DXGI format and alpha mode to a fixture with matching block size.
#[allow(dead_code)] // Each integration test compiles this module independently.
pub fn dx10(dxgi: u32, alpha: u32, width: u32, height: u32, count: u32) -> Vec<u8> {
    let code = match dxgi {
        71 | 72 | 80 => b"DXT1",
        77 | 78 | 84 | 98 | 99 => b"DXT5",
        _ => panic!("unknown fixture DXGI format {dxgi}"),
    };
    let mut bytes = texture(code, width, height, count);
    bytes[84..88].copy_from_slice(b"DX10");
    bytes.splice(
        128..128,
        [dxgi, 3, 0, 1, alpha]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    bytes
}
