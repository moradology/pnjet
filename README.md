# `pnjet`

`pnjet` is a PNG encoder and decoder for tile-serving workloads, originally
part of [cogzilla](https://github.com/moradology/cogzilla).

## Example

```rust
use pnjet::{BitDepth, ColorType, Encoder, decode_png_image, decode_png_rgba};

// One RGBA pixel.
let rgba = [51, 102, 153, 255];
let mut encoder = Encoder::new();
let png = encoder.encode(&rgba, 1, 1, ColorType::Rgba, BitDepth::Eight)?;

let (width, height, pixels) = decode_png_rgba(&png)?;
assert_eq!((width, height), (1, 1));
assert_eq!(pixels, rgba);

let image = decode_png_image(&png)?;
assert_eq!(image.color_type(), ColorType::Rgba);

// Reuse the encoder and an output buffer across images.
let mut out = Vec::new();
encoder.encode_into(&[0, 128, 255], 3, 1, ColorType::Gray, BitDepth::Eight, &mut out)?;
# Ok::<(), pnjet::Error>(())
```

## Behavior

- **Decoder scope.** Every standard color type and bit depth (1/2/4/8/16-bit
  Gray, RGB, Indexed, GrayAlpha, RGBA; non-interlaced and Adam7). Chunk CRCs and
  framing are checked, and decoded size is capped at 256 MiB
  (`MAX_DECODED_BYTES`).
- **Encoder.** A reusable `Encoder` Sub-filters rows with SIMD and keeps its
  scratch and compressor state between images.
- **Decoded output** (`DecodedImage`) is always 8-bit with a `color_type()` of
  `Gray`, `Rgb` (RGB, or Indexed without transparency) or `Rgba`. It is never
  `GrayAlpha`: GrayAlpha expands to RGBA, as does any Gray, RGB or Indexed
  image with effective `tRNS` transparency. 16-bit samples keep their high
  byte (16-bit input decodes to 8-bit, so precision is lost); 1/2/4-bit gray is scaled to the full 0–255 range. `decode_png_rgba`
  always returns RGBA.
- **Encoding** (`Encoder`) supports Gray, RGB, GrayAlpha and RGBA at 8 or 16
  bits (`encode`, `encode_into`) and 8-bit Indexed with `PLTE`/`tRNS`
  (`encode_indexed`, `encode_indexed_into`). Callers that filter their own
  scanlines can use `encode_prefiltered_into` and
  `encode_indexed_prefiltered_into`, which validate lengths and filter bytes.
  The `*_into` methods write into a caller-owned `Vec<u8>` and reuse its
  capacity.
- **Errors** are a typed, `#[non_exhaustive]` `Error` enum (signature, header,
  dimensions, chunk, CRC, limit, deflate, buffer length, palette, …).
- **`empty_transparent_png`** returns a fully transparent `size`×`size` RGBA
  PNG. Sizes 256 and 512 are cached after first use. It returns
  `Error::InvalidDimensions` if `size == 0`.
- **`dimensions`** reads width and height from the first 29 bytes of a PNG.

## Backends and targets

Requires Rust 1.88 or later.

| Target | Build | Compression (encode) | SIMD |
| --- | --- | --- | --- |
| Native, default | `c-codecs` feature (default) | `libdeflater` (C), level 1 | — |
| Native, pure Rust | `default-features = false` | `flate2` with `zlib-rs` | — |
| `x86_64` | any | as above | SSE2 unfilter (Sub/Avg for 4-byte pixels, Paeth for 3/4-byte); AVX2 Sub filter, runtime-detected |
| `aarch64` with NEON | any | as above | NEON Sub filter; NEON Paeth unfilter (3/4-byte pixels) on little-endian only |
| `wasm32` | `c-codecs` has no effect | stored (uncompressed) deflate blocks | `simd128` Sub filter when enabled at compile time |

Decoding always inflates with `flate2`/`zlib-rs`, on every target and feature
set; `c-codecs` affects encoding only. On `wasm32`, encoding writes
uncompressed stored deflate blocks, so PNGs are valid but large; this trades
size for speed for in-memory browser use.
Other targets use portable scalar code.

## Safety

Production code uses `unsafe` at 12 SIMD sites. The AVX2 Sub filter
`filter_sub_avx2` is the only `unsafe fn`. All 11 `unsafe` blocks across
SSE2, AVX2, NEON and WebAssembly `simd128` have `SAFETY` comments.
Unit tests add four unsafe calls comparing AVX2 with scalar code.
PNG parsing, inflation and framing use safe Rust.

## Verification

The [Lean 4 proofs](proofs/lean) cover handwritten models of individual
filter operations. For byte inputs, Paeth's signed 16-bit arithmetic
does not overflow and its predictor follows RFC 2083's tie order (left,
above, upper left). Average rounds the widened sum down after division
by two and reconstructs the byte modulo 256. For 1–4 bytes per pixel,
the Sub model selects the left byte or zero at the row start in each
full 16-byte block. The proofs do not establish equivalence to the Rust
implementation, correctness of full row loops or scalar tails, or memory safety.

[`oracle/check.py`](https://github.com/moradology/pnjet/blob/main/oracle/check.py)
compares exact samples against libpng
(via `imagecodecs`) across all filter types, odd widths, bit depths and color
types. It checks Gray and RGB `tRNS` keys before 16-bit samples are narrowed,
indexed Adam7 images with and without transparency, empty passes, and all
five filters in each Adam7 pass. It runs both compression backends:

```sh
uv run --no-project --python 3.12 oracle/check.py
```

### Kani proves

On x86_64, five [Kani harnesses](src/kani_proofs.rs) check the Rust row
kernels against scalar results for every byte value within these bounds:

- **SSE2 Paeth** reconstructs one- and two-pixel RGB and RGBA rows byte for
  byte. The second pixel covers arbitrary left, above and upper-left values,
  including ties.
- **SSE2 Average and Sub** reconstruct both pixels of an eight-byte RGBA row
  exactly, including wrapping addition.
- **AVX2 Sub** stays within the input and output slices, matches the scalar
  filter and leaves the output suffix untouched for 1–4 bytes per pixel.
  Row lengths are 0–4, 16–20 and 32–36 bytes, covering up to two full
  vector blocks and up to four tail bytes.

Run `cargo kani --output-format terse -j 2` with Kani 0.68.0. Under
`cfg(kani)`, [Rust models](src/simd_intrinsics.rs) supply the lane operations
and unaligned 16-byte accesses. The proofs assume these models match the
hardware intrinsics and cover only the row sizes above.

## License

Licensed under either of MIT or Apache-2.0 at your option.
