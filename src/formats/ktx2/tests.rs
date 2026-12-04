use super::*;
use std::io::Cursor;

use crate::synthetic_ktx2 as fixture;

// Two sorted UTF-8 keys with opaque binary values and zero alignment padding.
const KVD: &[u8] = b"\x03\0\0\0a\0\xff\0\x06\0\0\0xyz\0\0\x80\0\0";

fn payload(file: &[u8], index: u32) -> &[u8] {
    let at = 80 + 24 * index as usize;
    let offset = long(file, at) as usize;
    &file[offset..offset + long(file, at + 8) as usize]
}

#[test]
fn every_supported_format_preserves_each_retained_block_and_metadata_byte() {
    for vk in [133, 137, 139, 142, 145] {
        for kvd in [KVD, &[][..]] {
            let input = fixture::texture(vk, 33, 7, 6, kvd);
            let mut ktx = Ktx2::read(Cursor::new(&input)).unwrap();
            for drop in [0, 1, 5] {
                let mut out = Vec::new();
                ktx.write_mip_tail(drop, &mut out).unwrap();
                let reread = Ktx2::read(Cursor::new(&out)).unwrap();
                let texture = reread.texture();
                assert_eq!(texture.vk_format, vk);
                assert_eq!(texture.dimensions.width, 33 >> drop);
                assert_eq!(texture.dimensions.height, (7 >> drop).max(1));
                assert_eq!(texture.mip_count, 6 - drop);
                let original_dfd = 80 + 24 * 6;
                let new_dfd = 80 + 24 * texture.mip_count as usize;
                let size = word(&input, 52) as usize + kvd.len();
                assert_eq!(
                    out[new_dfd..new_dfd + size],
                    input[original_dfd..original_dfd + size]
                );
                for i in 0..texture.mip_count {
                    assert_eq!(payload(&out, i), payload(&input, i + drop));
                }
                if drop == 0 {
                    assert_eq!(out, input);
                }
            }
            let mut out = Vec::new();
            assert!(ktx.write_mip_tail(6, &mut out).is_err());
            assert!(out.is_empty());
        }
    }
}

#[test]
fn cap_selects_largest_stored_level_using_both_axes() {
    let mut texture = Texture {
        vk_format: 142,
        dimensions: Dimensions {
            width: 1,
            height: 4097,
        },
        mip_count: 13,
    };
    for (cap, index, height) in [
        (8192, 0, 4097),
        (4097, 0, 4097),
        (4096, 1, 2048),
        (2048, 1, 2048),
        (2047, 2, 1024),
        (512, 3, 512),
        (1, 12, 1),
    ] {
        assert_eq!(
            first_level_for_cap(&texture, cap).unwrap(),
            Some((index, Dimensions { width: 1, height }))
        );
    }
    texture.mip_count = 2;
    assert_eq!(first_level_for_cap(&texture, 2047).unwrap(), None);
    assert!(first_level_for_cap(&texture, 0).is_err());
    texture.mip_count = 33;
    assert!(first_level_for_cap(&texture, 1).is_err());
}

fn rejected(bytes: &[u8], reason: &str) {
    let error = Ktx2::read(Cursor::new(bytes))
        .err()
        .expect("invalid fixture parsed");
    assert!(
        error.to_string().contains(reason),
        "expected {reason}, got {error}"
    );
}

#[test]
fn invalid_header_or_section_extent_is_rejected() {
    let input = fixture::texture(142, 17, 2, 4, KVD);
    rejected(&input[..79], "header");
    rejected(&input[..175], "level index");
    rejected(&input[..220], "metadata");
    for (at, value, reason) in [
        (0, 0, "identifier"),
        (12, 141, "Vulkan"),
        (12, 146, "Vulkan"),
        (16, 2, "2D"),
        (20, 0, "width"),
        (24, 0, "height"),
        (28, 1, "2D"),
        (32, 1, "layers"),
        (36, 6, "faces"),
        (40, 0, "count"),
        (40, 6, "count"),
        (44, 2, "supercompression"),
        (64, 4, "global"),
        (72, 8, "global"),
        (48, 175, "DFD"),
        (52, 28, "DFD"),
        (56, 232, "KVD"),
        (60, 0, "KVD"),
        (60, 19, "KVD"),
        (60, u32::MAX - 3, "KVD"),
    ] {
        let mut bytes = input.clone();
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        rejected(&bytes, reason);
    }
}

#[test]
fn preserves_nondefault_color_and_alpha_semantics() {
    let mut bytes = fixture::texture(137, 8, 4, 2, &[]);
    let dfd = 80 + 2 * 24;
    bytes[dfd + 13..dfd + 16].copy_from_slice(&[10, 3, 1]); // P3, ITU, premultiplied.
    rejected(&bytes, "DFD sample");
    bytes[dfd + 31] |= 0x10; // Alpha is linear even when color is not.
    let mut ktx = Ktx2::read(Cursor::new(&bytes)).unwrap();
    let mut out = Vec::new();
    ktx.write_mip_tail(1, &mut out).unwrap();
    assert_eq!(out[104..104 + 60], bytes[dfd..dfd + 60]);
}

#[test]
fn dfd_must_describe_the_declared_bc_format() {
    let input = fixture::texture(142, 4, 4, 1, &[]);
    for (at, value) in [
        (0, 44),
        (4, 2),
        (8, 0),
        (10, 40),
        (12, 131),
        (13, 255),
        (14, 255),
        (15, 255),
        (16, 1),
        (20, 8),
        (21, 1),
        (30, 7),
        (31, 0),
        (32, 1),
        (39, 0),
        (43, 0),
        (44, 0),
        (47, 64),
    ] {
        let mut bytes = input.clone();
        bytes[104 + at] = value;
        rejected(&bytes, "DFD");
    }
}

#[test]
fn kvd_requires_complete_unique_terminated_keys_and_zero_padding() {
    for kvd in [
        b"\xff\xff\xff\xff".as_slice(),
        b"\0\0\0\0",
        b"\x01\0\0\0\0\0\0\0",
        b"\x04\0\0\0abcd",
        b"\x03\0\0\0a\0bX",
        b"\x02\0\0\0\xff\0\0\0",
        b"\x04\0\0\0\xef\xbb\xbf\0",
        b"\x02\0\0\0b\0\0\0\x02\0\0\0a\0\0\0",
        b"\x02\0\0\0a\0\0\0\x02\0\0\0a\0\0\0",
    ] {
        rejected(&fixture::texture(133, 1, 1, 1, kvd), "KVD");
    }
}

#[test]
fn orientation_requires_two_2d_axes_and_a_terminator_inside_the_record() {
    for (value, valid) in [
        (b"rd\0".as_slice(), true),
        (b"ru\0", true),
        (b"ld\0", true),
        (b"lu\0", true),
        (b"rd", false),
        (b"r\0", false),
        (b"rdi\0", false),
        (b"dr\0", false),
        (b"rd\0\0", false),
    ] {
        let mut record = b"KTXorientation\0".to_vec();
        record.extend(value);
        let mut kvd = (record.len() as u32).to_le_bytes().to_vec();
        kvd.extend(record);
        kvd.resize(kvd.len().next_multiple_of(4), 0);
        let bytes = fixture::texture(133, 8, 8, 2, &kvd);
        if valid {
            Ktx2::read(Cursor::new(bytes)).unwrap();
        } else {
            rejected(&bytes, "KTXorientation");
        }
    }
}

// Move the payloads as well as their index entries so the gap is the only defect.
fn insert_gap_before_mip(file: &[u8], mip: usize, gap: usize) -> Vec<u8> {
    let mut bytes = file.to_vec();
    let start = long(file, 80 + 24 * mip) as usize;
    bytes.splice(start..start, std::iter::repeat_n(0, gap));
    for index in 0..=mip {
        let at = 80 + 24 * index;
        let offset = long(file, at) + gap as u64;
        bytes[at..at + 8].copy_from_slice(&offset.to_le_bytes());
    }
    bytes
}

#[test]
fn extra_zero_block_before_first_physical_mip_is_input_padding_only() {
    let kvd = b"\x12\0\0\0KTXorientation\0rd\0\0\0";
    let canonical = fixture::texture(133, 8, 8, 2, kvd);
    assert_eq!(long(&canonical, 104), 200);
    let mut padded = insert_gap_before_mip(&canonical, 1, 8);
    let mut reader = Ktx2::read(Cursor::new(&padded)).unwrap();
    let mut out = Vec::new();
    reader.write_mip_tail(0, &mut out).unwrap();
    assert_eq!(out, canonical);
    out.clear();
    reader.write_mip_tail(1, &mut out).unwrap();
    let tail = Ktx2::read(Cursor::new(&out)).unwrap();
    assert_eq!(tail.texture().mip_count, 1);
    assert_eq!(
        tail.texture().dimensions,
        Dimensions {
            width: 4,
            height: 4
        }
    );
    assert_eq!(long(&out, 80), 176);
    assert_eq!(out[104..172], canonical[128..196]); // DFD and KVD
    assert_eq!(payload(&out, 0), &canonical[200..208]);

    padded[207] = 1;
    rejected(&padded, "mip padding");
    for gap in [4, 16] {
        rejected(&insert_gap_before_mip(&canonical, 1, gap), "mip 1");
    }
    rejected(&insert_gap_before_mip(&canonical, 0, 8), "mip 0");
    let bc7 = fixture::texture(145, 8, 8, 2, kvd);
    for gap in [8, 16] {
        rejected(&insert_gap_before_mip(&bc7, 1, gap), "mip 1");
    }
}

#[test]
fn payload_offsets_lengths_and_physical_order_are_checked() {
    let input = fixture::texture(145, 19, 5, 4, KVD);
    let smallest = 80 + 3 * 24;
    let start = long(&input, smallest);
    for (at, value, reason) in [
        (smallest, start - 1, "mip 3"),
        (smallest, start + 16, "mip 3"),
        (80, u64::MAX, "mip 0"),
        (80 + 24, start, "mip 1"),
        (80 + 8, 16, "length"),
        (smallest + 16, u64::MAX, "length"),
    ] {
        let mut bytes = input.clone();
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        rejected(&bytes, reason);
    }
    rejected(&input[..input.len() - 1], "mip 0");
    let mut bytes = input.clone();
    bytes.push(0);
    rejected(&bytes, "trailing");
    let mut bytes = fixture::texture(142, 1, 1, 1, &[]);
    bytes[104 + 60] = 0xff;
    rejected(&bytes, "mip padding");
    let mut bytes = fixture::texture(145, 1, 1, 1, &[]);
    bytes[20..28].fill(0xff); // 2^60 blocks of 16 bytes exceed u64.
    rejected(&bytes, "length");
}

#[test]
fn reader_skips_payload_and_writer_streams_only_retained_bytes() {
    struct Source {
        file: Cursor<Vec<u8>>,
        readable_end: u64,
    }
    impl Read for Source {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert!(self.file.position() + buf.len() as u64 <= self.readable_end);
            assert!(buf.len() <= 128 * 1024, "unbounded payload read");
            self.file.read(buf)
        }
    }
    impl Seek for Source {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.file.seek(pos)
        }
    }

    let bytes = fixture::texture(142, 2048, 1024, 4, KVD);
    let first_payload = long(&bytes, 80 + 3 * 24);
    let base_payload = long(&bytes, 80);
    let mut ktx = Ktx2::read(Source {
        file: Cursor::new(bytes),
        readable_end: first_payload,
    })
    .unwrap();
    ktx.source.readable_end = base_payload;
    ktx.write_mip_tail(1, io::sink()).unwrap();
    assert_eq!(ktx.source.file.position(), base_payload);
}

#[test]
fn truncation_after_index_validation_fails_the_streaming_write() {
    let mut input = fixture::texture(142, 1024, 16, 4, KVD);
    let mut ktx = Ktx2::read(Cursor::new(&mut input)).unwrap();
    ktx.source.get_mut().truncate(512);
    let error = ktx.write_mip_tail(1, io::sink()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
}

#[test]
fn both_dds_scratch_writers_check_the_limit_before_writing_a_header() {
    use crate::formats::dds::Dds;
    let mut ktx = Ktx2::read(Cursor::new(fixture::texture(133, 4, 4, 1, &[]))).unwrap();
    let mut dds = Dds::read(Cursor::new(crate::synthetic_dds::dx10(71, 1, 4, 4, 1))).unwrap();
    // Model a BC1 row that fits a 32-bit linear size but leaves only 7 bytes for the header.
    let width = (1 << 31) - 4;
    let length = u64::from(width) * 2;
    dds.surface.size.width = width;
    dds.lengths[0] = length;
    ktx.texture.dimensions.width = width;
    ktx.levels[0].length = length;
    let mut out = Vec::new();
    for result in [
        dds.write_dds_input(0, &mut out),
        ktx.write_dds_input(0, &mut out),
    ] {
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("32-bit texconv input size limit"),
            "{err}"
        );
    }
    assert!(out.is_empty());
}

#[test]
fn header_declarations_distinguish_unsupported_from_malformed() {
    use Ktx2ReadError::{Malformed, Unsupported};
    for (offset, value, unsupported) in [
        (12, 141u32, true),
        (28, 1, true),
        (32, 1, true),
        (36, 6, true),
        (44, 1, true),
        (16, 2, false),
        (36, 0, false),
        (36, 2, false),
        (64, 4, false),
    ] {
        let mut bytes = fixture::texture(142, 8, 8, 2, &[]);
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        let message = match Ktx2::read_classified(Cursor::new(&bytes)) {
            Err(Unsupported(message)) if unsupported => message,
            Err(Malformed(message)) if !unsupported => message,
            _ => panic!("wrong classification for {value} at offset {offset}"),
        };
        assert!(
            matches!(Ktx2::read(Cursor::new(&bytes)), Err(e) if e.kind() == io::ErrorKind::InvalidData && e.to_string() == message)
        );
    }
}

#[test]
fn stream_invalid_data_remains_an_io_error() {
    struct BrokenRead;
    impl Seek for BrokenRead {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            Ok(if pos == SeekFrom::End(0) { 80 } else { 0 })
        }
    }
    impl Read for BrokenRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::InvalidData, "stream failure"))
        }
    }
    assert!(
        matches!(Ktx2::read_classified(BrokenRead), Err(Ktx2ReadError::Io(e)) if e.kind() == io::ErrorKind::InvalidData)
    );
    assert!(matches!(Ktx2::read(BrokenRead), Err(e) if e.to_string() == "stream failure"));
}

#[test]
fn inspected_mips_report_payload_bytes_and_cap_fit() -> io::Result<()> {
    let ktx = Ktx2::read(Cursor::new(fixture::texture(133, 16, 8, 2, KVD)))?;
    assert_eq!((ktx.payload_length(0)?, ktx.payload_length(1)?), (64, 16));
    assert_eq!(ktx.total_payload_bytes(), 80);
    assert!(matches!(ktx.payload_length(2), Err(e) if e.kind() == io::ErrorKind::InvalidInput));
    let dimensions = Dimensions {
        width: 16,
        height: 8,
    };
    assert_eq!(ktx.fit_cap(16)?, CapFit::Keep { dimensions });
    assert_eq!(
        ktx.fit_cap(8)?,
        CapFit::RetainMipTail {
            first_level: 1,
            target: Dimensions {
                width: 8,
                height: 4
            }
        }
    );
    assert_eq!(ktx.fit_cap(7)?, CapFit::ReencodingRequired { dimensions });
    assert!(matches!(ktx.fit_cap(0), Err(e) if e.kind() == io::ErrorKind::InvalidInput));
    Ok(())
}
