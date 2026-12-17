# `pnjet`

`pnjet` is a PNG encoder and decoder for tile-serving workloads, originally
part of [cogzilla](https://github.com/moradology/cogzilla).

## Example

```rust
use pnjet::{Format, ImageView, decode, encode};

let rgba = [51, 102, 153, 255];
let png = encode(&rgba, 1, 1, Format::Rgba8)?;
let image = decode(&png)?;
assert_eq!((image.width(), image.height()), (1, 1));
assert_eq!(image.into_rgba8()?, rgba);

let png = ImageView::rgba8(&rgba, 1, 1).encode()?;
assert_eq!(decode(&png)?.pixels(), rgba);
# Ok::<(), pnjet::Error>(())
```

## Behavior

- **Decoder scope.** Every standard color type and bit depth (1/2/4/8/16-bit
  Gray, RGB, Indexed, GrayAlpha, RGBA; non-interlaced and Adam7). Chunk CRCs and
  framing are checked. Each axis must be in the PNG range 1 through 2³¹ − 1,
  and decoded output is capped at 256 MiB
  (`MAX_DECODED_BYTES`).
- **Decoded output** (`Image`) is always 8-bit with a `color_type()` of
  `Gray`, `Rgb` (RGB, or Indexed without transparency) or `Rgba`. It is never
  `GrayAlpha`: GrayAlpha expands to RGBA, as does any Gray, RGB or Indexed
  image with effective `tRNS` transparency. 16-bit samples keep their high
  byte, losing precision. Packed grayscale expands to the full 0–255 range.
  Use `decode_rgba` for direct RGBA8 output without a compact intermediate.
- **Encoding** accepts packed 8-bit pixels via `encode` and 8-bit palette
  indices via `encode_indexed` with RGB triples and optional alpha values.
  Use `encode_filtered` for non-indexed PNG scanlines with a filter byte
  per row, including packed grayscale and big-endian 16-bit samples.
  Use `encode_indexed_filtered` for prefiltered 8-bit palette indices.
  A reusable `Encoder` also accepts plain 16-bit samples and retains its
  Sub-filter scratch across calls, including on wasm32. Each PNG owns its
  output buffer. Images must fit the decoder's compact output limit.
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
`filter_sub_avx2` is the only `unsafe fn`. All production `unsafe` blocks across
SSE2, AVX2, NEON and WebAssembly `simd128` have `SAFETY` comments.
Unit tests add four unsafe calls comparing AVX2 with scalar code.
PNG parsing, inflation and framing use safe Rust.

## Verification

Unit tests exhaustively check `paeth_predictor` over all 256³ byte triples and
`unfilter_scanline` (Average) over all 256² `(a, b)` pairs against RFC 2083, and
compare the SIMD Sub/Avg/Paeth kernels against scalar references across byte
widths and row lengths.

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

On x86_64, [kernel](src/kani_proofs.rs) and
[decoder](src/decode/kani_proofs.rs) harnesses check the Rust row kernels
against scalar results within these bounds:

- **Predictors** cover all byte triples for signed Paeth distances, RFC
  tie-breaking and Average rounding and wrapping.
- **Scanline dispatch** covers both first and subsequent rows. Sub, Up and
  Average reconstruct three pixels at 1–4 bytes per pixel. Paeth reconstructs
  three pixels at 1 byte per pixel and two pixels at 2–4 bytes per pixel.
  Each byte lane in turn has arbitrary filtered bytes and, on subsequent
  rows, arbitrary bytes above it. Other lanes are zero. Every output byte
  is checked. The separate SSE2 proofs below vary all lanes together.
- **SSE2 Paeth** reconstructs one- and two-pixel RGB and RGBA rows byte for
  byte. The second pixel covers arbitrary left, above and upper-left values,
  including ties.
- **SSE2 Average and Sub** reconstruct both pixels of an eight-byte RGBA row
  exactly, including wrapping addition.
- **AVX2 Sub** stays within the input and output slices, matches the scalar
  filter and leaves the output suffix untouched for 1–4 bytes per pixel.
  Row lengths are 0–4, 16–20, 31 and 32–36 bytes, covering up to two full
  vector blocks and a maximum tail of 15 bytes.

Run `cargo kani --output-format terse -j 4` with Kani 0.68.0. Under
`cfg(kani)`, [Rust models](src/simd_intrinsics.rs) supply the lane operations
and unaligned 16-byte accesses. The proofs assume these models match the
hardware intrinsics and cover only the row sizes above.

## License

Licensed under either of MIT or Apache-2.0 at your option.
