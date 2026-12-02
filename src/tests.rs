use super::*;

fn fixture(name: &str) -> Vec<u8> {
    let hex = include_str!("../tests/fixtures/legacy.txt")
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(key, _)| *key == name)
        .unwrap()
        .1;
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn encoded(original: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    encode(original, &mut raw).unwrap();
    raw
}

fn assert_roundtrip(original: &[u8]) {
    let raw = encoded(original);
    assert!(raw.starts_with(container::MAGIC));
    assert!(!container::parse(&raw).unwrap().legacy);
    let mut restored = Vec::new();
    decode(&raw, &mut restored).unwrap();
    assert_eq!(restored, original);
}

fn stored_zlib(plain: &[u8]) -> Vec<u8> {
    let len = u16::try_from(plain.len()).unwrap();
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(plain);
    zlib.extend_from_slice(&adler32(plain).to_be_bytes());
    zlib
}

fn png(chunks: &[(&[u8; 4], &[u8])], trailing: &[u8]) -> Vec<u8> {
    let mut data = fixture("png")[..33].to_vec(); // Independent, fixed IHDR fixture.
    for (kind, payload) in chunks {
        data.extend_from_slice(&build_png_chunk(kind, payload));
    }
    data.extend_from_slice(PNG_IEND);
    data.extend_from_slice(trailing);
    data
}

#[test]
fn reads_actual_legacy_archives() {
    for name in ["png", "jpeg", "progressive"] {
        let raw = fixture(&format!("{name}_raw"));
        assert!(container::parse(&raw).unwrap().legacy);
        let mut restored = Vec::new();
        decode(&raw, &mut restored).unwrap();
        assert_eq!(restored, fixture(name), "legacy {name}");
    }
}

#[test]
fn new_png_and_jpeg_containers_roundtrip() {
    for name in ["png", "jpeg", "progressive"] {
        assert_roundtrip(&fixture(name));
    }
}

#[test]
fn preserves_metadata_unknown_chunks_and_trailing_bytes() {
    let zlib = stored_zlib(&[0, 255, 0, 0]);
    let data = png(
        &[
            (b"tEXt", b"Before\0metadata"),
            (b"IDAT", &zlib),
            (b"tEXt", b"After\0metadata"),
            (b"vpAg", b"unknown ancillary chunk"),
        ],
        b"arbitrary\0trailing bytes",
    );
    assert_roundtrip(&data);
}

#[test]
fn preserves_apng_frame_chunks() {
    let zlib = stored_zlib(&[0, 255, 0, 0]);
    let mut actl = 2u32.to_be_bytes().to_vec();
    actl.extend_from_slice(&0u32.to_be_bytes());
    let mut fctl = Vec::new();
    for value in [0u32, 1, 1, 0, 0] {
        fctl.extend_from_slice(&value.to_be_bytes());
    }
    fctl.extend_from_slice(&[0, 1, 0, 10, 0, 0]);
    let mut second_fctl = fctl.clone();
    second_fctl[..4].copy_from_slice(&1u32.to_be_bytes());
    let mut fdat = 2u32.to_be_bytes().to_vec();
    fdat.extend_from_slice(&stored_zlib(&[0, 0, 255, 0]));
    let data = png(
        &[
            (b"acTL", &actl),
            (b"fcTL", &fctl),
            (b"IDAT", &zlib),
            (b"fcTL", &second_fctl),
            (b"fdAT", &fdat),
        ],
        b"",
    );
    assert_roundtrip(&data);
}

#[test]
fn preserves_empty_and_split_idat_boundaries() {
    let zlib = stored_zlib(&[0, 255, 0, 0]);
    for split in 0..=zlib.len() {
        assert_roundtrip(&png(
            &[
                (b"IDAT", b""),
                (b"IDAT", &zlib[..split]),
                (b"IDAT", b""),
                (b"IDAT", &zlib[split..]),
                (b"IDAT", b""),
            ],
            b"",
        ));
    }
}

#[test]
fn rejects_crc_errors_and_missing_or_truncated_iend() {
    let original = fixture("png");
    for crc_byte in [32, original.len() - 13, original.len() - 1] {
        let mut data = original.clone();
        data[crc_byte] ^= 1;
        assert!(encode(&data, &mut Vec::new()).unwrap_err().contains("CRC"));
    }
    for end in original.len() - 12..original.len() {
        assert!(encode(&original[..end], &mut Vec::new()).is_err());
    }
}

#[test]
fn rejects_nonconsecutive_idat_and_duplicate_ihdr() {
    let zlib = stored_zlib(&[0, 255, 0, 0]);
    let data = png(
        &[
            (b"IDAT", &zlib[..4]),
            (b"tEXt", b"Key\0value"),
            (b"IDAT", &zlib[4..]),
        ],
        b"",
    );
    assert!(encode(&data, &mut Vec::new()).unwrap_err().contains("连续"));
    let data = png(&[(b"IHDR", &fixture("png")[16..29]), (b"IDAT", &zlib)], b"");
    assert!(encode(&data, &mut Vec::new()).unwrap_err().contains("重复"));
}

#[test]
fn rejects_invalid_zlib_and_incomplete_or_extra_deflate() {
    let original = stored_zlib(&[0, 255, 0, 0]);
    let mut invalid_header = original.clone();
    invalid_header[0] ^= 1;
    let mut wrong_adler = original.clone();
    *wrong_adler.last_mut().unwrap() ^= 1;
    let mut not_final = original.clone();
    not_final[2] = 0; // Stored DEFLATE block with BFINAL unset.
    let mut extra = original.clone();
    extra.insert(extra.len() - 4, 42);
    for zlib in [invalid_header, wrong_adler, not_final, extra] {
        assert!(encode(&png(&[(b"IDAT", &zlib)], b""), &mut Vec::new()).is_err());
    }
}

#[test]
fn detects_header_corruption_and_changes_to_preserved_png_bytes() {
    for name in ["png", "jpeg"] {
        let raw = encoded(&fixture(name));
        for pos in 0..58 {
            let mut damaged = raw.clone();
            damaged[pos] ^= 1;
            assert!(
                decode(&damaged, &mut Vec::new()).is_err(),
                "{name} byte {pos}"
            );
        }
    }
    let raw = encoded(&fixture("png"));
    // Change verbatim IHDR or IEND bytes without changing their lengths.
    for pos in [58 + 4, raw.len() - 1] {
        let mut damaged = raw.clone();
        damaged[pos] ^= 1;
        assert!(
            decode(&damaged, &mut Vec::new())
                .unwrap_err()
                .contains("原文件 SHA-256")
        );
    }
}

#[test]
fn rejects_truncated_containers_and_trailing_payload() {
    for raw in [fixture("png_raw"), encoded(&fixture("png"))] {
        for end in 0..raw.len() {
            assert!(
                decode(&raw[..end], &mut Vec::new()).is_err(),
                "length {end}"
            );
        }
        let mut extra = raw;
        extra.push(0);
        assert!(decode(&extra, &mut Vec::new()).is_err());
    }
}

#[test]
fn rejects_unknown_container_version() {
    let mut raw = encoded(&fixture("png"));
    raw[8] = 255;
    assert!(decode(&raw, &mut Vec::new()).unwrap_err().contains("版本"));
}

fn wrap_png(original: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    container::encode(container::PNG, original, payload, &mut raw).unwrap();
    raw
}

#[test]
fn verifies_original_hash_and_detects_pixel_corruption() {
    let original = fixture("png");
    let raw = encoded(&original);
    let parsed = container::parse(&raw).unwrap();
    let mut changed = original.clone();
    changed[0] ^= 1;
    let raw = wrap_png(&changed, parsed.payload);
    assert!(
        decode(&raw, &mut Vec::new())
            .unwrap_err()
            .contains("原文件 SHA-256")
    );

    // Change an actual pixel in the stored-block plaintext. PNG's regenerated
    // CRC/Adler checks alone pass, so the original-file hash must catch it.
    let mut payload = parsed.payload.to_vec();
    let plaintext_end = payload.len() - 4 - PNG_IEND.len();
    payload[plaintext_end - 1] ^= 1;
    let raw = wrap_png(&original, &payload);
    assert!(
        decode(&raw, &mut Vec::new())
            .unwrap_err()
            .contains("原文件 SHA-256")
    );
}

#[test]
fn enforces_original_size_for_new_and_legacy_archives() {
    let original = fixture("png");
    let raw = encoded(&original);
    let payload = container::parse(&raw).unwrap().payload;
    for len in [original.len() - 1, original.len() + 1] {
        let raw = wrap_png(&vec![0; len], payload);
        assert!(decode(&raw, &mut Vec::new()).unwrap_err().contains("长度"));
        let mut legacy = fixture("png_raw");
        legacy[1..5].copy_from_slice(&(len as u32).to_le_bytes());
        assert!(
            decode(&legacy, &mut Vec::new())
                .unwrap_err()
                .contains("长度")
        );
    }
}

#[test]
fn rejects_invalid_png_payload_lengths_and_idat_totals() {
    let original = fixture("png");
    let raw = encoded(&original);
    let payload = container::parse(&raw).unwrap().payload;
    // Offsets in the documented PNG payload, using the fixed legacy fixture.
    // pre_len=25, idat_count=1, corrections_len=28, plaintext_len=4.
    for offset in [0, 31, 39, 71, 79] {
        let mut damaged = payload.to_vec();
        damaged[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&wrap_png(&original, &damaged), &mut Vec::new()).is_err());
    }
    for size in [0u32, 1, 14, 16, u32::MAX] {
        let mut damaged = payload.to_vec();
        damaged[35..39].copy_from_slice(&size.to_le_bytes());
        assert!(
            decode(&wrap_png(&original, &damaged), &mut Vec::new())
                .unwrap_err()
                .contains("IDAT 长度")
        );
        let mut legacy = fixture("png_raw");
        legacy[40..44].copy_from_slice(&size.to_le_bytes());
        assert!(
            decode(&legacy, &mut Vec::new())
                .unwrap_err()
                .contains("IDAT 长度")
        );
    }
}

#[test]
fn propagates_output_errors() {
    struct BrokenWriter;
    impl Write for BrokenWriter {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("test write failure"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let original = fixture("png");
    assert!(
        encode(&original, &mut BrokenWriter)
            .unwrap_err()
            .contains("test write failure")
    );
    assert!(
        decode(&encoded(&original), &mut BrokenWriter)
            .unwrap_err()
            .contains("test write failure")
    );
}
