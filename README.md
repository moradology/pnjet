# `pnjet`

`pnjet` is a PNG encoder and decoder for tile-serving workloads.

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

`unsafe` is used only for SIMD intrinsics. Library code (excluding tests) has
14 `unsafe` sites: 3 `unsafe fn` (the AVX2 Sub filter and the SSE2/NEON Paeth
step helpers) and 11 `unsafe` blocks around SSE2, AVX2, NEON and `simd128`
loads, stores and arithmetic. All but the `simd128` block carry a `SAFETY`
comment. Unit tests add 4 more `unsafe` calls that compare the AVX2 path with the scalar one. All
other code, including PNG parsing, inflate and framing, is safe Rust.

## Verification

[Lean 4 proofs](proofs/lean) show that Paeth picks the same byte as the PNG
specification, including ties, and that Average rounds down and wraps the
result to one byte. For pixels of 1–4 bytes, the Sub encoder selects the
correct byte from the pixel to the left, or zero at the start of the row,
in every full 16-byte block. These proofs cover standalone mathematical
models written by hand. They are not mechanically extracted from Rust.

[`oracle/check.py`](oracle/check.py) compares exact samples against libpng
(via `imagecodecs`) across all filter types, odd widths, bit depths and color
types, using PyPNG for Adam7 inputs. It runs both compression backends:

```sh
uv run --no-project --python 3.12 oracle/check.py
```

## License

Requires Rust 1.88 or later. Licensed under either of MIT or Apache-2.0 at
your option.
