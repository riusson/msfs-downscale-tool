/// Generate a KTX2 in memory from synthetic 4x4 blocks. `kvd` includes
/// record lengths and padding; pass an empty slice for an absent section.
pub fn texture(vk: u32, width: u32, height: u32, count: u32, kvd: &[u8]) -> Vec<u8> {
    let (model, block, channels): (u8, usize, &[u8]) = match vk {
        133 => (128, 8, &[1]),
        137 => (130, 16, &[15, 0]),
        139 => (131, 8, &[0]),
        142 => (132, 16, &[64, 65]),
        145 => (134, 16, &[0]),
        _ => panic!("unknown fixture format {vk}"),
    };
    let dfd_at = 80 + 24 * count;
    let dfd_size = 28 + 16 * channels.len() as u32;
    let mut file = b"\xabKTX 20\xbb\r\n\x1a\n".to_vec();
    for field in [
        vk,
        1,
        width,
        height,
        0,
        0,
        1,
        count,
        0,
        dfd_at,
        dfd_size,
        if kvd.is_empty() { 0 } else { dfd_at + dfd_size },
        kvd.len() as u32,
    ] {
        file.extend(field.to_le_bytes());
    }
    file.resize(dfd_at as usize, 0);
    file.extend(dfd_size.to_le_bytes());
    file.extend([0; 4]);
    file.extend(2u16.to_le_bytes());
    file.extend(((dfd_size - 4) as u16).to_le_bytes());
    file.extend([model, 1, 1, 0, 3, 3, 0, 0, block as u8, 0, 0, 0, 0, 0, 0, 0]);
    for (i, &channel) in channels.iter().enumerate() {
        let bits = if vk == 145 { 128 } else { 64 };
        file.extend([64 * i as u8, 0, bits - 1, channel, 0, 0, 0, 0]);
        let (low, high) = if vk == 142 {
            (i32::MIN as u32, i32::MAX as u32)
        } else {
            (0, u32::MAX)
        };
        file.extend(low.to_le_bytes());
        file.extend(high.to_le_bytes());
    }
    file.extend(kvd);
    file.resize(file.len().next_multiple_of(block), 0);
    for index in (0..count).rev() {
        let w = (width >> index).max(1) as usize;
        let h = (height >> index).max(1) as usize;
        let length = w.div_ceil(4) * h.div_ceil(4) * block;
        let at = 80 + 24 * index as usize;
        for (i, value) in [file.len(), length, length].into_iter().enumerate() {
            file[at + 8 * i..at + 8 * (i + 1)].copy_from_slice(&(value as u64).to_le_bytes());
        }
        file.extend((0..length).map(|n| (0xb1 + index as u8).wrapping_add(n as u8)));
    }
    file
}
