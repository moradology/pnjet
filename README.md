# `pnjet`

Fast, bounded PNG decoder (SIMD unfiltering, 1/2/4/8/16-bit Gray/RGB/Indexed/GrayAlpha/RGBA, Adam7) and fast PNG encoder (SIMD Sub filtering, scratch-buffer reuse, indexed/RGBA/RGB/GA/Gray, `libdeflater` on native + pure-Rust `zlib-rs` fallback).

The default native build enables `c-codecs`. Use `default-features = false` for pure Rust. WebAssembly builds use the Rust backend automatically.

```rust
use pnjet::{decode_png_rgba, encode_filtered_png};

// One RGBA pixel. Each row starts with its PNG filter byte (0 = None).
let row = [0, 51, 102, 153, 255];
let png = encode_filtered_png(1, 1, 6, &row);
let (width, height, rgba) = decode_png_rgba(&png).unwrap();
assert_eq!((width, height), (1, 1));
assert_eq!(rgba, &row[1..]);
```

Requires Rust 1.88 or later. Licensed under MIT or Apache-2.0 at your option.
