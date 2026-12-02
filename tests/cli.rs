use std::path::Path;
use std::process::{Command, Output};

fn fixture(name: &str) -> Vec<u8> {
    let hex = include_str!("fixtures/legacy.txt")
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

fn run(mode: &str, source: &Path, target: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_flimg"))
        .args(["-m", mode, "-i"])
        .arg(source)
        .arg("-o")
        .arg(target)
        .output()
        .unwrap()
}

#[test]
fn cli_reads_old_files_and_writes_new_files() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let archive = dir.path().join("archive.raw");
    let output = dir.path().join("restored.png");
    let original = fixture("png");
    std::fs::write(&archive, fixture("png_raw")).unwrap();
    let result = run("decode", &archive, &output);
    assert!(result.status.success(), "{:?}", result);
    assert_eq!(std::fs::read(&output).unwrap(), original);

    std::fs::write(&source, &original).unwrap();
    assert!(run("encode", &source, &archive).status.success());
    let raw = std::fs::read(&archive).unwrap();
    assert!(raw.starts_with(b"FLIMG\r\n\x1a"));
    let payload_len = u64::from_le_bytes(raw[18..26].try_into().unwrap());
    assert_eq!(raw.len() as u64, 58 + payload_len);
    assert!(run("decode", &archive, &output).status.success());
    assert_eq!(std::fs::read(output).unwrap(), original);
}

#[test]
fn verification_failure_preserves_destination_and_cleans_temporary_output() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let archive = dir.path().join("archive.raw");
    let output = dir.path().join("restored.png");
    let neighbor = dir.path().join("restored.flimg.tmp");
    std::fs::write(&neighbor, b"another file").unwrap();
    std::fs::write(&source, fixture("png")).unwrap();
    assert!(run("encode", &source, &archive).status.success());
    let valid = std::fs::read(&archive).unwrap();

    let mut bad_payload = valid.clone();
    *bad_payload.last_mut().unwrap() ^= 1;
    let mut bad_original_hash = valid;
    bad_original_hash[26] ^= 1;

    for damaged in [bad_payload, bad_original_hash] {
        std::fs::write(&archive, damaged).unwrap();
        std::fs::write(&output, b"existing destination").unwrap();
        let result = run("decode", &archive, &output);
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&result.stderr).contains("SHA-256"));
        assert_eq!(std::fs::read(&output).unwrap(), b"existing destination");
        assert_eq!(std::fs::read(&neighbor).unwrap(), b"another file");
        assert_eq!(dir.path().read_dir().unwrap().count(), 4);
    }
}

#[test]
fn concurrent_outputs_with_the_same_stem_preserve_both_files_and_neighbor() {
    let dir = tempfile::tempdir().unwrap();
    let png_raw = dir.path().join("png.raw");
    let jpeg_raw = dir.path().join("jpeg.raw");
    let png = dir.path().join("photo.png");
    let jpeg = dir.path().join("photo.jpg");
    let neighbor = dir.path().join("photo.flimg.tmp");
    std::fs::write(&png_raw, fixture("png_raw")).unwrap();
    std::fs::write(&jpeg_raw, fixture("jpeg_raw")).unwrap();
    std::fs::write(&neighbor, b"another file").unwrap();
    std::thread::scope(|scope| {
        let png_job = scope.spawn(|| run("decode", &png_raw, &png));
        let jpeg_job = scope.spawn(|| run("decode", &jpeg_raw, &jpeg));
        for result in [png_job.join().unwrap(), jpeg_job.join().unwrap()] {
            assert!(result.status.success(), "{result:?}");
        }
    });
    assert_eq!(std::fs::read(png).unwrap(), fixture("png"));
    assert_eq!(std::fs::read(jpeg).unwrap(), fixture("jpeg"));
    assert_eq!(std::fs::read(neighbor).unwrap(), b"another file");
    assert_eq!(dir.path().read_dir().unwrap().count(), 5);
}
