# /// script
# dependencies = ["imagecodecs==2026.11.11", "numpy==2.5.5", "pypng==0.20220715.0"]
# ///
"""libpng supplies independent input and checks both pnjet compressor backends."""

import io
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path

import imagecodecs as ic
import numpy as np
import png as pypng

assert ic.png_version() == "libpng 1.6.59", ic.png_version()
F = ic.PNG.FILTER


def chunk(kind, data):
    return (
        struct.pack(">I", len(data))
        + kind
        + data
        + struct.pack(">I", zlib.crc32(kind + data))
    )


def packed(w, h, bits, ct):
    limit = 1 << bits
    rows = (np.arange(w * h).reshape(h, w) % limit).astype("u1")
    shifts = np.arange(bits - 1, -1, -1)
    packed = np.packbits(((rows[..., None] >> shifts) & 1).reshape(h, -1), axis=1)
    scan = b"".join(b"\0" + row.tobytes() for row in packed)
    header = struct.pack(">IIBBBBB", w, h, bits, ct, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
    if ct == 3:
        lut = np.arange(limit, dtype="u1")
        plte = np.stack([lut, 255 - lut, lut ^ 85], axis=1).tobytes()
        trns = (255 - lut).tobytes()
        png += chunk(b"PLTE", plte) + chunk(b"tRNS", trns)
    return png + chunk(b"IDAT", zlib.compress(scan)) + chunk(b"IEND", b"")


def chunks(data):
    pos = 8
    while pos < len(data):
        size = int.from_bytes(data[pos : pos + 4], "big")
        yield data[pos + 4 : pos + 8], data[pos + 8 : pos + 8 + size]
        pos += 12 + size


def cases():
    rng = np.random.default_rng(343)
    for width in (1, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33):
        for c in (1, 2, 3, 4):
            for bits in (8, 16):
                shape = (5, width, c) if c != 1 else (5, width)
                pixels = rng.integers(0, 1 << bits, shape, dtype=f"u{bits // 8}")
                for mode in (F.NONE, F.SUB, F.UP, F.AVG, F.PAETH, F.ALL):
                    yield ic.png_encode(pixels, filter=mode), pixels
    # Generate Adam7 streams with an independent writer. libpng verifies the
    # source pixels before the Rust decoder sees them. Encoders take plain rows.
    for gray, alpha, depth in [(True, False, 1), (False, True, 8), (False, False, 16)]:
        channels = (1 if gray else 3) + int(alpha)
        rows = rng.integers(0, 1 << depth, (9, 17 * channels), dtype="u2")
        output = io.BytesIO()
        pypng.Writer(
            17, 9, greyscale=gray, alpha=alpha, bitdepth=depth, interlace=True
        ).write(output, rows.tolist())
        blob = output.getvalue()
        image = ic.png_decode(blob)
        np.testing.assert_array_equal(
            image.reshape(rows.shape), rows * (255 if depth == 1 else 1)
        )
        yield blob, image
    for ct, bits in [(0, 1), (0, 2), (0, 4), (3, 1), (3, 2), (3, 4), (3, 8)]:
        png = packed(17, 3, bits, ct)
        yield png, ic.png_decode(png)


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    expected = []
    manifest = []
    seen = set()
    for i, (png, pixels) in enumerate(cases()):
        base = root / str(i)
        height, width = pixels.shape[:2]
        bits, ct = png[24:26]
        base.with_suffix(".png").write_bytes(png)
        base.with_suffix(".samples").write_bytes(pixels.tobytes())
        # pnjet expands LA to RGBA and returns the most significant byte of u16.
        raw = (pixels >> 8).astype("u1") if bits == 16 else pixels
        if ct == 4:
            raw = raw[..., [0, 0, 0, 1]]
        base.with_suffix(".raw").write_bytes(raw.tobytes())
        if png[28]:
            manifest.append(f"{i} {width} {height} {ct} {bits} adam7")
            continue
        data = bytearray()
        for key, body in chunks(png):
            if key == b"IDAT":
                data.extend(body)
            if key in (b"PLTE", b"tRNS"):
                base.with_suffix("." + key.decode().lower()).write_bytes(body)
        scan = zlib.decompress(data)
        seen.update(scan[:: len(scan) // height])
        base.with_suffix(".filtered").write_bytes(scan)
        manifest.append(f"{i} {width} {height} {ct} {bits}")
        if ct != 3 or bits == 8:
            expected.append((base.with_suffix(".out"), pixels))
        if ct != 3 and bits == 8:
            expected.append((base.with_suffix(".sub"), pixels))
    assert seen == set(range(5)) and len(manifest) == 538
    (root / "cases").write_text("\n".join(manifest))
    for flags in ([], ["--no-default-features"]):
        subprocess.run(
            ["cargo", "run", "--locked", "--example", "png_oracle", *flags, "--", tmp],
            check=True,
        )
        for path, reference in expected:
            decoded = ic.png_decode(path.read_bytes())
            assert decoded.dtype == reference.dtype
            np.testing.assert_array_equal(decoded, reference, err_msg=path.name)
            path.unlink()
        print(flags, len(manifest), "decoded", len(expected), "encoded")
