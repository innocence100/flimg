# flimg

Lossless JPEG/PNG preprocessor for general-purpose archivers (zpaq, 7z, zstd, etc.).

Zero dependencies on preflate-rs container crate — uses the preflate core directly
for PNG, and Lepton for JPEG. No Zstd layer, no patched libraries. PNG output
contains filtered scanline data and reconstruction corrections; JPEG output
contains a Lepton stream. Versioned containers include SHA-256 integrity checks.

## Architecture

| Format | Method | Dependency |
|--------|--------|-----------|
| JPEG | Lepton re-encoding (~22% reduction, byte-identical) | `lepton_jpeg` |
| PNG | IDAT parsing → preflate core DEFLATE decompression → filtered scanline storage (byte-identical) | `preflate-rs` core only |

Unlike [`rawflate`](https://github.com/innocence100/rawflate), flimg does NOT use `preflate-container`. It parses PNG IDAT
chunks manually and uses `PreflateStreamProcessor` directly on the extracted
DEFLATE data, checking that the entire stream was consumed. Reconstruction uses
`recreate_whole_deflate_stream` + hand-built IDAT chunks + CRC-32.

All non-IDAT bytes are preserved, including post-IDAT metadata, APNG frame chunks,
the original IEND, and trailing bytes. APNG's additional frames are stored verbatim.
Encoding rejects invalid chunk CRCs, missing IEND, nonconsecutive IDAT chunks,
invalid zlib headers/checksums, and incomplete or partially processed DEFLATE data.

No Zstd anywhere in the pipeline. PNG `.raw` payloads contain plaintext +
corrections — directly compressible by zpaq.

| | rawflate | flimg |
|---|---|---|
| preflate-rs dep | container crate (fork + 3 patches) | **core crate direct** (upstream v0.7.6, zero patches) |
| Zstd | `PreflateContainerProcessor` + `no_zstd=true` | **nonexistent** |
| PNG handling | container scans IDAT + pre-decompression | **IDAT parser preserving metadata and frame chunks** |
| JPEG | lepton_jpeg | same |
| CI | clones fork to ../preflate-rs | **zero clone step** |
| codec dependencies | container + zstd + preflate core | **preflate core + lepton_jpeg** |

## Usage

```bash
flimg -m encode -i photo.jpg -o photo.jpg.raw
flimg -m decode -i photo.jpg.raw -o restored.jpg
flimg -m encode -i icon.png  -o icon.png.raw
flimg -m decode -i icon.png.raw  -o restored.png
```

## Format compatibility and integrity

- Encoding writes the versioned **v1** format with `FLIMG` magic, 64-bit file and
  payload lengths, and a single SHA-256 of the complete original file.
- Decoding automatically accepts both v1 and legacy files starting with `0x01`
  (JPEG) or `0x02` (PNG). No migration or extra option is needed for intact legacy files.
- Old flimg binaries cannot decode v1 files; use this decoder for newly encoded files.
- The decoder checks container structure and lengths, then verifies the restored
  file's length and SHA-256 before committing the output.
- Legacy files have no stored hash. They receive structural and restored-length
  checks, but cannot gain full integrity verification retroactively. Data already
  discarded by the old PNG encoder cannot be recovered; affected files with a
  restored-length mismatch now report an error.

The byte layout and codec versions are documented in [FORMAT.md](FORMAT.md).

## Building

Requires Rust ≥ 1.89.

```bash
cargo build --release --locked
```

Run the roundtrip, corruption, legacy compatibility, and CLI tests with
`cargo test --locked`.
