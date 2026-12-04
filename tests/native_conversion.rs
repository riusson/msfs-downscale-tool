#![cfg(any(
    all(windows, feature = "bundled-texconv"),
    all(target_os = "linux", feature = "linux-encoder")
))]

#[path = "support/dds.rs"]
mod dds;
#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/package.rs"]
mod package;

use msfs_downscale::{
    build::{build_with_texconv, converter_formats, plan_id},
    models::{Dimensions, TextureAction},
    planning::preview_aggressive,
    validation::verify_completed,
};
use std::fs;

fn level(bytes: &[u8], i: usize) -> usize {
    let at = 80 + 24 * i;
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize
}

// First decoded BC4 sample (also the alpha block of BC3 and each BC5 channel).
fn channel(block: &[u8], signed: bool) -> i32 {
    let endpoint = |x: u8| {
        if signed {
            i32::from(x as i8).max(-127)
        } else {
            i32::from(x)
        }
    };
    let (a, b) = (endpoint(block[0]), endpoint(block[1]));
    match i32::from(block[2] & 7) {
        0 => a,
        1 => b,
        i if a > b => ((8 - i) * a + (i - 1) * b) / 7,
        i @ 2..=5 => ((6 - i) * a + (i - 1) * b) / 5,
        6 if signed => -127,
        6 => 0,
        _ if signed => 127,
        _ => 255,
    }
}

fn fill_bc5(blocks: &mut [u8], red: i8, green: i8) {
    for block in blocks.as_chunks_mut::<16>().0 {
        block.fill(0);
        block[..2].fill(red as u8);
        block[8..10].fill(green as u8);
    }
}

fn fill_bc5_levels(discarded: &mut [u8], retained: &mut [u8]) {
    fill_bc5(discarded, 96, -96);
    assert_eq!(retained.len(), 32); // 8×4: two equal-area blocks.
    let (left, right) = retained.split_at_mut(16);
    fill_bc5(left, -96, 80);
    fill_bc5(right, -32, 16);
}

fn assert_bc5_average(smallest: &[u8]) {
    let red = channel(smallest, true);
    let green = channel(&smallest[8..], true);
    assert!(
        (red + 64).abs() <= 4 && (green - 48).abs() <= 4,
        "expected the retained blocks' average (-64, 48), got ({red}, {green})"
    );
}

fn rgb_bc3(block: &[u8]) -> [i32; 3] {
    let endpoint = |i| i32::from(u16::from_le_bytes([block[i], block[i + 1]]));
    [(11, 31), (5, 63), (0, 31)].map(|(shift, mask)| {
        let component = |i| ((endpoint(i) >> shift) & mask) * 255 / mask;
        let (a, b) = (component(8), component(10));
        match block[12] & 3 {
            0 => a,
            1 => b,
            2 => (2 * a + b) / 3,
            _ => (a + 2 * b) / 3,
        }
    })
}

#[test]
fn pinned_converter_preserves_signed_channels_srgb_and_source_headers_in_dds() {
    let f = package::Fixture::new();
    let mut legacy = dds::texture(b"BC5S", 16, 8, 2);
    let mut dx10 = dds::dx10(84, 3, 32, 16, 1);
    let (discarded, retained) = legacy[128..].split_at_mut(4 * 2 * 16);
    fill_bc5_levels(discarded, retained);
    fill_bc5(&mut dx10[148..], -64, 48);
    let mut srgb = dds::texture(b"DXT5", 32, 16, 1);
    dds::tag_nvtt(&mut srgb, 0x4000_0001);
    for block in srgb[128..].as_chunks_mut::<16>().0 {
        block.fill(0);
        block[..2].fill(128);
        block[8..10].fill(0xff);
        block[12..].fill(0x44); // alternate white and black
    }
    let mut partial = dds::dx10(77, 1, 64, 32, 2);
    let (top, second) = partial[148..].split_at_mut((64 / 4) * (32 / 4) * 16);
    for (mip, color) in [(top, 0x00), (second, 0xff)] {
        for block in mip.as_chunks_mut::<16>().0 {
            block.fill(0);
            block[..2].fill(0xff); // opaque
            block[8..12].fill(color); // black top mip, white second mip
        }
    }
    let sources = [f.package(
        "synthetic-scenery",
        &[
            ("legacy.dds", &legacy),
            ("legacy.dds.json", br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#),
            ("dx10.dds", &dx10),
            ("dx10.dds.json", br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#),
            ("srgb.dds", &srgb),
            ("partial.dds", &partial),
        ],
    )];
    let (plan, inventory) = preview_aggressive(&sources, 8, || false).unwrap();
    assert_eq!(
        plan.packages["synthetic-scenery"]["partial.dds"].action,
        TextureAction::Resize {
            source_level: 1,
            target: Dimensions {
                width: 8,
                height: 4
            },
            mip_count: 4,
            retain_top: false,
        }
    );
    let dest = f.0.join("overlay");
    build_with_texconv(
        &sources,
        8,
        &plan_id(&plan).unwrap(),
        &dest,
        &f.0.join("work"),
        None,
        || false,
    )
    .unwrap();
    verify_completed(&sources, &plan, &inventory, &dest, true).unwrap();
    let out = fs::read(dest.join("srgb.dds")).unwrap();
    assert_eq!(&out[32..108], &srgb[32..108]);
    assert!((rgb_bc3(&out[144..])[0] - 188).abs() <= 9);
    assert!((channel(&out[144..], false) - 128).abs() <= 2);
    for (path, header, source) in [("legacy.dds", 128, legacy), ("dx10.dds", 148, dx10)] {
        let out = fs::read(dest.join(path)).unwrap();
        assert_eq!(&out[84..88], &source[84..88]);
        assert_eq!(&out[128..header], &source[128..header]);
        assert_eq!(out[28], 4);
        if path == "legacy.dds" {
            assert_eq!(&out[header..header + 32], &source[source.len() - 32..]);
        } else {
            assert!((channel(&out[header..], true) + 64).abs() <= 3);
            assert!((channel(&out[header + 8..], true) - 48).abs() <= 3);
        }
        assert_bc5_average(&out[out.len() - 16..]);
    }
    let out = fs::read(dest.join("partial.dds")).unwrap();
    assert_eq!(&out[12..16], &4u32.to_le_bytes()); // height
    assert_eq!(&out[16..20], &8u32.to_le_bytes()); // width
    assert_eq!(&out[28..32], &4u32.to_le_bytes()); // mip count
    let mut payload = &out[148..];
    for (level, blocks) in [2, 1, 1, 1].into_iter().enumerate() {
        let (mip, rest) = payload.split_at(blocks * 16);
        assert!(
            rgb_bc3(mip).iter().all(|&v| v >= 246),
            "mip {level} is not white"
        );
        assert!(channel(mip, false) >= 253, "mip {level} is not opaque");
        payload = rest;
    }
    assert!(payload.is_empty());
}

#[test]
fn pinned_converter_preserves_channels_alpha_and_mip_policy() {
    let f = package::Fixture::new();
    let work = f.0.join("shared-work");
    fs::create_dir(&work).unwrap();
    // Deliberately inheritable Everyone:Modify. Never plant or load a test DLL.
    #[cfg(windows)]
    assert!(
        std::process::Command::new("icacls")
            .arg(&work)
            .args(["/grant", "*S-1-1-0:(OI)(CI)M"])
            .status()
            .unwrap()
            .success()
    );
    #[cfg(windows)]
    {
        let wrong = f.0.join("wrong-texconv.exe");
        fs::write(&wrong, b"synthetic executable stand-in").unwrap();
        assert!(
            converter_formats(Some(&wrong))
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
    }
    assert_eq!(converter_formats(None).unwrap(), [133, 137, 139, 142, 145]);
    for (name, vk, count, premult) in [
        ("bc1", 133, 1, false),
        ("bc3", 137, 1, false),
        ("bc3-srgb", 137, 1, false),
        ("bc3-premult", 137, 1, true),
        ("bc4", 139, 1, false),
        ("bc5", 142, 2, false),
        ("bc7", 145, 1, false),
    ] {
        let kvd = b"\x04\0\0\0k\0v\0";
        let (width, height) = if name == "bc5" { (16, 8) } else { (32, 16) };
        let mut bytes = ktx2::texture(vk, width, height, count, kvd);
        let dfd = 80 + count as usize * 24;
        bytes[dfd + 15] = u8::from(premult);
        if name == "bc3-srgb" {
            bytes[dfd + 14] = 2;
            bytes[dfd + 31] |= 0x10; // Alpha stays linear.
        }
        let start = level(&bytes, (count - 1) as usize);
        let block_bytes = if matches!(vk, 133 | 139) { 8 } else { 16 };
        if vk == 142 {
            let top = level(&bytes, 0);
            let (prefix, discarded) = bytes.split_at_mut(top);
            fill_bc5_levels(discarded, &mut prefix[start..]);
        } else {
            for block in bytes[start..].chunks_exact_mut(block_bytes) {
                block.fill(0);
                match vk {
                    133 => block[4..].fill(0xff), // transparent selector
                    137 => {
                        block[..2].fill(128);
                        block[8..10].copy_from_slice(&0x4000u16.to_le_bytes()); // red = 66
                        if name == "bc3-srgb" {
                            block[8..10].fill(0xff);
                            block[12..].fill(0x44); // alternate white and black
                        }
                    }
                    139 => {
                        block[1] = 255;
                        let bits = (0..16).fold(0u64, |bits, i| bits | ((i % 2) << (3 * i)));
                        block[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
                    }
                    _ => {
                        // BC7 mode 6: identical RGBA endpoints [120,60,180,128], zero indices.
                        block[..8]
                            .copy_from_slice(&[0x40, 0x1e, 0xcf, 0xe3, 0xd1, 0x6a, 0x81, 0x40]);
                    }
                }
            }
        }
        let requires_mips = count > 1 || name == "bc3";
        let sidecar: &[u8] = if !requires_mips {
            br#"{"Flags":[]}"#
        } else {
            br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#
        };
        let sources = [f.package(name, &[("t.ktx2", &bytes), ("t.ktx2.json", sidecar)])];
        let (plan, inventory) = preview_aggressive(&sources, 8, || false).unwrap();
        let dest = f.0.join(format!("{name}-bundle"));
        build_with_texconv(
            &sources,
            8,
            &plan_id(&plan).unwrap(),
            &dest,
            &work,
            None,
            || false,
        )
        .unwrap();
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        verify_completed(&sources, &plan, &inventory, &dest, true).unwrap();
        let package = dest;
        assert_eq!(fs::read(package.join("t.ktx2.json")).unwrap(), sidecar);
        let out = fs::read(package.join("t.ktx2")).unwrap();
        assert_eq!(out[40], if requires_mips { 4 } else { 1 });
        let top = &out[level(&out, 0)..];
        match vk {
            133 => {
                assert!(
                    u16::from_le_bytes([top[0], top[1]]) <= u16::from_le_bytes([top[2], top[3]])
                );
                assert_eq!(top[4] & 3, 3);
            }
            137 => {
                assert!((channel(top, false) - 128).abs() <= 2);
                let expected = if name == "bc3-srgb" { 188 } else { 66 };
                assert!((rgb_bc3(&top[16..])[0] - expected).abs() <= 9);
            }
            139 => assert!(
                (channel(&top[8..], false) - 128).abs() <= 10,
                "linear average"
            ),
            142 => {
                assert_eq!(top, &bytes[start..start + 32]);
                assert_bc5_average(&out[level(&out, 3)..]);
            }
            145 => {
                let mut rgba = [0; 64];
                bcdec_rs::bc7(&top[..16], &mut rgba, 16);
                for (value, expected) in rgba[..4].iter().zip([120, 60, 180, 128]) {
                    assert!(
                        value.abs_diff(expected) <= 3,
                        "BC7 sample: {:?}",
                        &rgba[..4]
                    );
                }
            }
            _ => unreachable!(),
        }
    }
}
