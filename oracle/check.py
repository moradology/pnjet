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


def keyed_cases():
    for gray, depths in [(True, (1, 2, 4, 8, 16)), (False, (8, 16))]:
        for bits in depths:
            mask = (1 << bits) - 1
            key = [0x1235] if gray else [0x1235, 0x5678, 0x9ABC]
            key = [v & mask for v in key]
            # Flip one low bit per channel. At 16 bits all these opaque
            # neighbors have exactly the same output color as the key.
            row = key.copy()
            for i in range(len(key)):
                neighbor = key.copy()
                neighbor[i] ^= 1
                row.extend(neighbor)
            output = io.BytesIO()
            pypng.Writer(
                len(key) + 1,
                1,
                greyscale=gray,
                bitdepth=bits,
                transparent=key[0] if gray else tuple(key),
            ).write(output, [row])
            blob = output.getvalue()
            image = ic.png_decode(blob)
            opaque = 65535 if bits == 16 else 255
            np.testing.assert_array_equal(image[0, :, -1], [0] + [opaque] * len(key))
            yield blob, image


def adam7_rows(w, h, pixel_bits):
    for index, (x, y, dx, dy) in enumerate(pypng.adam7):
        width = len(range(x, w, dx))
        if width:
            for _ in range(y, h, dy):
                yield index, (width * pixel_bits + 7) // 8


def cases():
    rng = np.random.default_rng(343)
    for width in (1, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33):
        for c in (1, 2, 3, 4):
            for bits in (8, 16):
                shape = (5, width, c) if c != 1 else (5, width)
                pixels = rng.integers(0, 1 << bits, shape, dtype=f"u{bits // 8}")
                for mode in (F.NONE, F.SUB, F.UP, F.AVG, F.PAETH, F.ALL):
                    yield ic.png_encode(pixels, filter=mode), pixels
    yield from keyed_cases()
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
    colors = [(11, 22, 33), (44, 55, 66), (77, 88, 99), (100, 150, 200)]
    transparent = [(*colors[0], 0), (*colors[1], 127), *colors[2:]]
    for w, h in [(1, 1), (1, 8), (8, 1), (2, 2), (3, 5), (7, 7)]:
        indices = rng.integers(0, 4, (h, w), dtype="u1")
        indices[0, 0] = 0
        for palette in (colors, transparent):
            output = io.BytesIO()
            pypng.Writer(w, h, bitdepth=2, palette=palette, interlace=True).write(
                output, indices.tolist()
            )
            blob = output.getvalue()
            assert blob[25] == 3 and blob[28] == 1
            image = ic.png_decode(blob)
            assert image.shape == (h, w, len(palette[0]))
            yield blob, image

    # PyPNG writes filter 0. Any residual bytes are valid for RGBA8, so
    # let libpng reconstruct the pixels for each other filter in every pass.
    header = struct.pack(">IIBBBBB", 17, 9, 8, 6, 0, 0, 1)
    for mode in range(1, 5):
        scan = b"".join(bytes([mode]) + rng.bytes(n) for _, n in adam7_rows(17, 9, 32))
        blob = (
            b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(scan))
            + chunk(b"IEND", b"")
        )
        yield blob, ic.png_decode(blob)

    for ct, bits in [(0, 1), (0, 2), (0, 4), (3, 1), (3, 2), (3, 4), (3, 8)]:
        png = packed(17, 3, bits, ct)
        yield png, ic.png_decode(png)


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    expected = []
    manifest = []
    seen = set()
    pass_filters = [set() for _ in pypng.adam7]
    for i, (png, pixels) in enumerate(cases()):
        base = root / str(i)
        height, width = pixels.shape[:2]
        bits, ct = png[24:26]
        base.with_suffix(".png").write_bytes(png)
        # pnjet expands LA to RGBA and returns the most significant byte of u16.
        raw = (pixels >> 8).astype("u1") if bits == 16 else pixels
        if raw.ndim == 3 and raw.shape[-1] == 2:
            raw = raw[..., [0, 0, 0, 1]]
        base.with_suffix(".raw").write_bytes(raw.tobytes())
        entry = f"{i} {width} {height} {ct} {bits}"
        data = bytearray()
        keyed = False
        for key, body in chunks(png):
            if key == b"IDAT":
                data.extend(body)
            if key == b"tRNS" and ct in (0, 2):
                keyed = True
            if key in (b"PLTE", b"tRNS"):
                base.with_suffix("." + key.decode().lower()).write_bytes(body)
        scan = zlib.decompress(data)
        if png[28]:
            channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[ct]
            pos = 0
            for index, size in adam7_rows(width, height, bits * channels):
                pass_filters[index].add(scan[pos])
                pos += 1 + size
            assert pos == len(scan), entry
        else:
            seen.update(scan[:: len(scan) // height])
        # The encoder accepts neither interlacing nor Gray/RGB keys.
        if png[28] or keyed:
            manifest.append(entry + " decode-only")
            continue
        base.with_suffix(".filtered").write_bytes(scan)
        manifest.append(entry)
        if ct != 3 or bits == 8:
            expected.append((base.with_suffix(".out"), pixels))
        if ct == 3 and bits == 8:
            expected.append((base.with_suffix(".sub"), pixels))
            # packed() emits unfiltered index rows. Drop each filter byte.
            rows = np.frombuffer(scan, dtype="u1").reshape(height, width + 1)
            assert not rows[:, 0].any()
            base.with_suffix(".samples").write_bytes(rows[:, 1:].tobytes())
        if ct != 3 and bits == 8:
            base.with_suffix(".samples").write_bytes(pixels.tobytes())
            expected.append((base.with_suffix(".sub"), pixels))
    assert seen == set(range(5)), seen
    assert all(filters == set(range(5)) for filters in pass_filters), pass_filters
    assert len(manifest) == 561, len(manifest)
    (root / "cases").write_text("\n".join(manifest))
    for flags in ([], ["--no-default-features"]):
        subprocess.run(
            ["cargo", "run", "--example", "png_oracle", *flags, "--", tmp],
            check=True,
        )
        for path, reference in expected:
            decoded = ic.png_decode(path.read_bytes())
            assert decoded.dtype == reference.dtype
            np.testing.assert_array_equal(decoded, reference, err_msg=path.name)
            path.unlink()
        print(flags, len(manifest), "decoded", len(expected), "encoded")
