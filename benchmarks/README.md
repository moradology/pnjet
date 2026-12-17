# PNG inflation comparison

Keep zlib-rs for decode for now. libdeflater is the strongest native candidate.
Blosc reduces WASM size but changes trailing-data handling and loses on some
small inputs. Neither replacement removes the need for an encoder. Before
switching, decide the IDAT trailing-data policy and measure peak memory on
large malformed inputs. The fixed-buffer candidates allocate the entire
expected output (up to 256 MiB) even for an invalid stream.

Install the WASM target with `rustup target add wasm32-unknown-unknown`.
Run `uv run --python 3.12 benchmarks/compare.py ../blosc-decode` from pnjet.
This builds disposable copies, replacing only the inflater. Results below
use pnjet 05d75e3, blosc-decode 8f6035c (std + zlib, no SIMD), libdeflater
1.27.0 and flate2 1.1.11 with zlib-rs 0.6.9 on Apple M5, rustc 1.95.0.

Full decode in ns including allocation, unfiltering, conversion and drop.
Each entry is the median across five fixed filter choices, adaptive filtering
and Adam7. Each case uses seven batches of at least 1 MiB of output, taking
the median after a byte check against independent RGBA samples. Repeat
means identical random rows. Noise uses independent seeded samples.

|Size|Input|Bits|zlib-rs|libdeflater|Blosc|
|---|---|---:|---:|---:|---:|
|31×33|Repeat|8|2693|2159|3493|
|31×33|Repeat|16|8457|6352|6618|
|31×33|Noise|8|2427|1007|1207|
|31×33|Noise|16|8570|6173|6819|
|511×513|Repeat|8|264937|202812|248083|
|511×513|Repeat|16|940750|744792|825104|
|511×513|Noise|8|509354|452750|458041|
|511×513|Noise|16|1819083|1531125|1623521|

libdeflater beat stock in 56/56 cases. Blosc beat stock in 43/56 cases. Median paired elapsed time ratios were 0.79 and 0.88.
These compare complete implementations, including different output
allocation strategies. A stripped release LTO cdylib exporting decode only
measured 351360 / 318448 / 318384 native bytes in table order. Scalar
wasm32-unknown-unknown measured 113109 / unavailable / 85649 bytes.
These sizes exclude encoding and are specific to this export.

All three passed the libpng oracle (538 decodes and 796 encodes per run,
both feature sets where supported). All rejected bad Adler-32, a missing
trailer byte, invalid header and 1025 bytes under a 1024-byte cap. Only
Blosc rejected a byte after a complete stream. The caller separately
requires exact filtered output length. Stock grew to 2048 bytes of capacity
for 1024 output bytes, both candidates reserved 1024. Blosc initializes
roughly 14 KiB of inline tables and lengths per call. The public one-shot
API offers no scratch parameter, so timings include fresh decoder state.

## Encode size vs time (Pareto frontier)

[`pareto/`](pareto) compares pnjet's palette encoder with the `png` crate's
presets on real tiles and plots the result as `pareto.png` (one example
scenario: 8-bit palette OpenStreetMap tiles). Timings vary a few percent
between runs and across machines; byte counts are deterministic.

```sh
cd benchmarks/pareto
./fetch_tiles.sh                                   # 12 small tiles, ~1 s apart
cargo run --release -- tiles > results.json
uv run --no-project --python 3.12 plot.py results.json ../pareto.png
```

