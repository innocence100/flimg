# flimg file format

All container integers are unsigned little-endian. PNG chunks stored inside a
payload retain their original PNG big-endian representation. Format versions are
independent of the application's Cargo package version.

## Version 1

| Offset | Bytes | Field |
|--------|-------|-------|
| 0 | 8 | Magic: `46 4c 49 4d 47 0d 0a 1a` (`FLIMG\r\n\x1a`) |
| 8 | 1 | Version: `1` |
| 9 | 1 | Kind: `1` = JPEG, `2` = PNG |
| 10 | 8 | Original file length |
| 18 | 8 | Payload length |
| 26 | 32 | SHA-256 of the complete original file |
| 58 | Payload length | Codec payload |

There are no bytes after the payload. Unknown versions and kinds are errors.
Container structure and lengths are checked when parsing. A single SHA-256 covers
the complete original file. Its length and hash are verified against the
reconstructed bytes before publishing the output. This detects changes to the
restored content, including pixels whose PNG CRCs and Adler-32 would otherwise
be regenerated during decoding.

### JPEG payload

A Lepton stream using the `lepton_jpeg` vector compatibility settings. The encoder
verifies the JPEG roundtrip before storing it. The initial v1 implementation uses
`lepton_jpeg` 0.5.8, as pinned in `Cargo.lock`.

### PNG payload

A `blob` consists of a `u32` byte length followed by exactly that many bytes.

1. `blob`: all chunks after the PNG signature and before the first IDAT.
2. Two original zlib header bytes.
3. `u32`: IDAT chunk count, greater than zero.
4. That many `u32` values: original IDAT data lengths, including zero-length chunks.
5. `blob`: preflate reconstruction corrections.
6. `blob`: DEFLATE plaintext (PNG filtered scanlines).
7. `blob`: all bytes following the last IDAT, including the original IEND and any
   bytes after it. APNG `fcTL`/`fdAT` chunks in this region are preserved verbatim.

No payload bytes may remain after these fields. Each blob/count must fit in its
32-bit field. Corrections use `preflate-rs` v0.7.6, commit
`3bcd33441849a8a25d2b26077128f4e3a88d071b`, with its default verification enabled.
The encoder requires complete DEFLATE consumption and a completed stream; inputs
exceeding the current processing limit are rejected rather than partially stored.

Reconstruction restores the PNG signature, the pre-IDAT bytes, the IDAT chunks,
and the post-IDAT bytes. The concatenated IDAT zlib stream consists of the stored
header, recreated DEFLATE stream, and plaintext Adler-32. IDAT sizes must sum to
exactly that zlib stream's length. Recomputed IDAT CRCs are byte-identical because
the encoder verifies the originals before accepting the file.

## Legacy unversioned format

| Offset | Bytes | Field |
|--------|-------|-------|
| 0 | 1 | Kind: `1` = JPEG, `2` = PNG |
| 1 | 4 | Original file length |
| 5 | Remaining file | Codec payload |

The JPEG payload is a Lepton stream. The PNG payload contains fields 1–6 of the
v1 PNG payload, without field 7. Legacy PNG reconstruction appends a canonical
IEND. The current decoder preserves that layout and checks the reconstructed
length, IDAT size totals, field bounds, and full PNG payload consumption.

Legacy files have no stored hash. Missing metadata or animation
data discarded by the old encoder cannot be reconstructed. Length mismatches are
reported instead of returning a successful lossy restoration.

The fixed legacy fixtures in `tests/fixtures/legacy.txt` were produced by flimg
commit `c6538ca` and include original PNG, baseline JPEG, and progressive JPEG
bytes. Keep these fixtures when updating dependencies. Any incompatible codec
payload change requires a new format version and retention of the old decoder.
