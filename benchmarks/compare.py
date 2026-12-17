# /// script
# dependencies = ["imagecodecs==2026.11.11", "numpy==2.5.5", "pypng==0.20220715.0"]
# ///
"""uv run --python 3.12 benchmarks/compare.py /path/to/blosc-decode"""
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zlib

import imagecodecs as ic
import numpy as np
import png

root = Path(__file__).resolve().parents[1]
other = Path(sys.argv[1]).resolve(strict=True)
F = ic.PNG.FILTER


def corpus(base):
    rng = np.random.default_rng(42)
    names = []
    for n in (31, 511):
        for noisy in (False, True):
            for bits in (8, 16):
                a = rng.integers(0, 1 << bits, (n+2, n, 4), dtype=f"u{bits//8}")
                if not noisy:
                    a[:] = a[:1]
                for mode in (F.NONE, F.SUB, F.UP, F.AVG, F.PAETH, F.ALL, None):
                    if mode is None:
                        buf = io.BytesIO()
                        png.Writer(n, n+2, greyscale=False, alpha=True, bitdepth=bits,
                                   interlace=True).write(buf, a.reshape(n+2, -1).tolist())
                        data = buf.getvalue()
                    else:
                        data = ic.png_encode(a, filter=mode)
                    name = f"{n}-{int(noisy)}-{bits}-{mode.name if mode else 'Adam7'}"
                    names.append(name)
                    (base / (name+".png")).write_bytes(data)
                    (base / (name+".raw")).write_bytes((a >> (bits-8)).astype("u1").tobytes())
    assert len(set(names)) == 56
    (base / "cases").write_text("\n".join(names))
    ok = zlib.compress(bytes(1024))
    for name, data in dict(ok=ok, short=ok[:-1], checksum=ok[:-1]+bytes([ok[-1]^1]),
                           extra=ok+b"x", overflow=zlib.compress(bytes(1025)), invalid=b"broken").items():
        (base / name).write_bytes(data)


def run(*args):
    subprocess.run(args, check=True)


with tempfile.TemporaryDirectory() as tmp:
    base = Path(tmp)
    corpus(base)
    for name, call in [
        ("stock", None),
        ("libdeflater", "libdeflater::Decompressor::new().zlib_decompress(src, out)"),
        ("blosc", "blosc_decode::zlib::decompress_into(src, out, &mut blosc_decode::zlib::ZlibScratch::new())"),
    ]:
        print("backend", name, flush=True)
        path = base / name
        shutil.copytree(root, path, ignore=shutil.ignore_patterns(".git", "target"))
        os.chdir(path)
        os.environ["CARGO_TARGET_DIR"] = str(path / "target")
        shutil.copy("benchmarks/time.rs", "examples/time.rs")
        if name == "blosc":
            with open("Cargo.toml", "a") as f:
                print('\n[dependencies.blosc-decode]\ndefault-features=false\nfeatures=["std","zlib"]\npath=', json.dumps(str(other)), file=f)
        if name == "libdeflater":
            oracle = Path("oracle/check.py")
            oracle.write_text(oracle.read_text().replace('([], ["--no-default-features"])', '([],)'))
        src = Path("src/lib.rs")
        text = src.read_text().replace("pub(crate) fn inflate_zlib", "pub fn inflate_zlib")
        if call:
            text = text[:text.index("    let mut dec = flate2::bufread::ZlibDecoder")].replace("use std::io::Read;", "")
            text += """
    out.resize(max_bytes, 0);
    let n = CALL.map_err(|_| Error::Deflate { message: "inflate".into() })?;
    out.truncate(n);
    // These benchmark adapters assume a single complete stream without padding.
    Ok(src.len())
}
""".replace("CALL", call)
        src.write_text(text)
        run("cargo", "run", "--release", "--example", "time")
        run(sys.executable, "oracle/check.py")
        # Retain the entire decode result, with no encoder or benchmark code.
        with open("Cargo.toml", "a") as f:
            print('\n[lib]\ncrate-type=["cdylib"]\n[profile.release]\nstrip=true\nlto=true', file=f)
        with src.open("a") as f:
            print('#[unsafe(no_mangle)] pub fn benchmark_decode(input: &[u8]) -> Result<Image, Error> { decode(input) }', file=f)
        run("cargo", "build", "--release")
        print("native", next(Path("target/release").glob("libpnjet.*"+("dylib" if sys.platform == "darwin" else "so"))).stat().st_size)
        if name != "libdeflater":
            run("cargo", "build", "--release", "--no-default-features", "--target", "wasm32-unknown-unknown")
            print("wasm", Path("target/wasm32-unknown-unknown/release/pnjet.wasm").stat().st_size)
