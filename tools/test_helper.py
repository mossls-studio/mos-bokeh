#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (C) 2026 MOSSLS

"""Protocol, rendering, callback, performance, and EffectCraft CLI E2E tests for mos.bokeh."""

from __future__ import annotations

import json
import math
import os
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path

MAGIC = "@ec-helper "
REPO_ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = REPO_ROOT / "tests" / "out"
EC_CLI = Path("/run/media/koggua/43B58C294509EAD9/ruanjian/EffectCraft/effectcraft-cli")
EFFECT_ID = "mos.bokeh"

# Parameter indices in declaration order (must match helper/src/manifest.rs).
I_RADIUS = 0
I_QUALITY = 1
I_ASPECT = 2
I_BLADES = 3
I_ROUNDNESS = 4
I_ROTATION = 5
I_RING = 6
I_HI_THRESH = 7
I_HI_GAIN = 8
I_MASK_LAYER = 9
I_INVERT_MASK = 10
I_MIX = 11


def default_flat() -> list[float]:
    return [16.0, 1.0, 1.0, 6.0, 15.0, 0.0, 0.0, 80.0, 100.0, -1.0, 0.0, 100.0]


def write_png(path: Path, w: int, h: int, rgba_f32: list[float], gain: float = 1.0) -> None:
    """Write premultiplied float RGBA as straight 8-bit sRGB-ish PNG (stdlib only)."""
    raw = bytearray()
    for y in range(h):
        raw.append(0)  # filter type 0
        row = y * w * 4
        for x in range(w):
            i = row + x * 4
            a = max(0.0, min(1.0, rgba_f32[i + 3]))
            if a > 1e-6:
                r = (rgba_f32[i] / a) * gain
                g = (rgba_f32[i + 1] / a) * gain
                b = (rgba_f32[i + 2] / a) * gain
            else:
                r = g = b = 0.0
            raw.append(int(max(0.0, min(1.0, r)) * 255.0 + 0.5))
            raw.append(int(max(0.0, min(1.0, g)) * 255.0 + 0.5))
            raw.append(int(max(0.0, min(1.0, b)) * 255.0 + 0.5))
            raw.append(int(a * 255.0 + 0.5))

    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b"")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(png)


def read_png_rgba(path: Path) -> tuple[int, int, bytearray]:
    """Minimal PNG decoder for 8-bit RGB/RGBA non-interlaced files (stdlib only)."""
    data = path.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", f"invalid PNG header: {path}"
    pos = 8
    w = h = color_type = bit_depth = 0
    idat = bytearray()
    while pos < len(data):
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        ctype = data[pos + 4 : pos + 8]
        cdata = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            w, h, bit_depth, color_type, comp, flt, inter = struct.unpack(">IIBBBBB", cdata)
            assert bit_depth == 8 and comp == 0 and flt == 0 and inter == 0, "unsupported PNG format"
        elif ctype == b"IDAT":
            idat.extend(cdata)
        elif ctype == b"IEND":
            break
    bpp = 4 if color_type == 6 else 3
    raw = zlib.decompress(bytes(idat))
    stride = w * bpp
    recon = bytearray(h * stride)
    src_i = 0
    for y in range(h):
        ftype = raw[src_i]
        src_i += 1
        row_off = y * stride
        for x in range(stride):
            v = raw[src_i]
            src_i += 1
            a = recon[row_off + x - bpp] if x >= bpp else 0
            b = recon[row_off - stride + x] if y > 0 else 0
            c = recon[row_off - stride + x - bpp] if (x >= bpp and y > 0) else 0
            if ftype == 0:
                recon[row_off + x] = v
            elif ftype == 1:
                recon[row_off + x] = (v + a) & 0xFF
            elif ftype == 2:
                recon[row_off + x] = (v + b) & 0xFF
            elif ftype == 3:
                recon[row_off + x] = (v + ((a + b) >> 1)) & 0xFF
            elif ftype == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                recon[row_off + x] = (v + pr) & 0xFF
            else:
                raise AssertionError(f"unsupported PNG filter {ftype}")
    if bpp == 4:
        return w, h, recon
    rgba = bytearray(w * h * 4)
    for i in range(w * h):
        rgba[i * 4 : i * 4 + 3] = recon[i * 3 : i * 3 + 3]
        rgba[i * 4 + 3] = 255
    return w, h, rgba


class HelperClient:
    def __init__(self, binary: Path, lang: str, frames_path: Path):
        env = os.environ.copy()
        env["MOS_LANG"] = lang
        env["MOS_BOKEH_LAYER_CACHE_SECS"] = "0"
        self.frames_path = frames_path
        self.proc = subprocess.Popen(
            [str(binary), "--effectcraft-helper"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
            bufsize=1,
        )

    def send(self, obj: dict) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(obj) + "\n")
        self.proc.stdin.flush()

    def recv(self) -> dict:
        assert self.proc.stdout is not None
        while True:
            line = self.proc.stdout.readline()
            if not line:
                err = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"helper exited unexpectedly; stderr={err}")
            if line.startswith(MAGIC):
                return json.loads(line[len(MAGIC) :])

    def write_frame(self, offset: int, px: list[float]) -> None:
        data = struct.pack(f"<{len(px)}f", *px)
        with open(self.frames_path, "r+b") as f:
            f.seek(offset)
            f.write(data)

    def read_frame(self, offset: int, w: int, h: int) -> list[float]:
        n = w * h * 4
        with open(self.frames_path, "rb") as f:
            f.seek(offset)
            raw = f.read(n * 4)
        assert len(raw) == n * 4
        return list(struct.unpack(f"<{n}f", raw))

    def close(self) -> None:
        try:
            self.send({"op": "shutdown"})
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()
            self.proc.wait(timeout=5)


def validate_manifest(m: dict, expected_lang: str) -> None:
    assert m["api"] == 2
    assert m["id"] == EFFECT_ID
    if expected_lang == "zh":
        assert m["name"] == "mos_散景"
        assert m["category"] == "MOS 模糊"
    else:
        assert m["name"] == "mos_bokeh"
        assert m["category"] == "MOS Blur"

    params = m["params"]
    assert len(params) == 12
    seen_ids = set()
    for p in params:
        pid = p["id"]
        assert pid not in seen_ids, f"duplicate param {pid}"
        seen_ids.add(pid)
        assert p.get("name"), f"missing name for {pid}"
        assert p.get("group"), f"missing group for {pid}"
        ptype = p["type"]
        if ptype == "slider":
            assert p["min"] <= p["default"] <= p["max"], f"slider default out of range: {pid}"
            if "sliderMin" in p and "sliderMax" in p:
                assert p["sliderMin"] <= p["sliderMax"], f"sliderMin > sliderMax: {pid}"
        elif ptype == "popup":
            opts = p["options"]
            assert isinstance(opts, list) and len(opts) == 3
            assert isinstance(p["default"], int) and 0 <= p["default"] < len(opts)


def make_starfield(w: int, h: int) -> list[float]:
    px = [0.0] * (w * h * 4)
    # Dark blue night backdrop with alpha=1
    for i in range(w * h):
        px[i * 4] = 0.02
        px[i * 4 + 1] = 0.03
        px[i * 4 + 2] = 0.06
        px[i * 4 + 3] = 1.0
    # Crisp bright specular dots of varied colors
    dots = [
        (w // 4, h // 3, 2, (1.0, 0.85, 0.55)),
        (w // 2, h // 2, 3, (1.0, 1.0, 1.0)),
        ((3 * w) // 4, h // 3, 2, (0.45, 0.8, 1.0)),
        (w // 3, (2 * h) // 3, 2, (1.0, 0.45, 0.65)),
        ((2 * w) // 3, (2 * h) // 3, 2, (0.55, 1.0, 0.72)),
    ]
    for cx, cy, r, (cr, cg, cb) in dots:
        for y in range(max(0, cy - r), min(h, cy + r + 1)):
            for x in range(max(0, cx - r), min(w, cx + r + 1)):
                if (x - cx) ** 2 + (y - cy) ** 2 <= r * r:
                    idx = (y * w + x) * 4
                    px[idx] = cr
                    px[idx + 1] = cg
                    px[idx + 2] = cb
                    px[idx + 3] = 1.0
    return px


def render_once(cli: HelperClient, offset: int, w: int, h: int, px: list[float], flat: list[float], instance: int = 1, time_s: float = 0.0, scale: float = 1.0) -> list[float]:
    cli.write_frame(offset, px)
    cli.send({
        "op": "render",
        "effect": EFFECT_ID,
        "instance": instance,
        "time": time_s,
        "frame": {"offset": offset, "width": w, "height": h, "origin": [0, 0], "scale": scale},
        "layer_size": [w / scale, h / scale],
        "flat": flat,
        "texts": [],
        "frame_rate": 30.0,
        "frame_range": [0.0, 10.0],
    })
    rep = cli.recv()
    assert rep["op"] == "done", f"expected done, got {rep}"
    return cli.read_frame(offset, w, h)


def test_describe_bilingual(binary: Path) -> None:
    manifests = {}
    for lang in ("zh", "en"):
        with tempfile.NamedTemporaryFile(delete=False) as tf:
            frames = Path(tf.name)
        try:
            cli = HelperClient(binary, lang, frames)
            cli.send({"op": "hello", "version": 1, "frames": str(frames)})
            hello = cli.recv()
            assert hello["op"] == "hello" and hello["version"] == 1
            assert hello["name"] == ("mos_散景" if lang == "zh" else "mos_bokeh")
            cli.send({"op": "describe"})
            desc = cli.recv()
            assert desc["op"] == "effects" and not desc["errors"]
            eff = desc["effects"][0]
            assert eff["padding"] is True
            validate_manifest(eff["manifest"], lang)
            manifests[lang] = eff["manifest"]
            cli.send({"op": "ping"})
            assert cli.recv()["op"] == "pong"
            cli.close()
        finally:
            frames.unlink(missing_ok=True)

    zh_p = {p["id"]: p for p in manifests["zh"]["params"]}
    en_p = {p["id"]: p for p in manifests["en"]["params"]}
    assert list(zh_p.keys()) == list(en_p.keys())
    assert len(zh_p["quality"]["options"]) == len(en_p["quality"]["options"]) == 3
    print("[PASS] bilingual hello/describe/ping manifest validation (zh & en)")


def test_padding_and_renders(binary: Path) -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(delete=False) as tf:
        frames = Path(tf.name)
    try:
        # Pre-allocate generous frame exchange file (1920x1080x16 = ~33MB + extra callback slots)
        with open(frames, "wb") as f:
            f.truncate(64 * 1024 * 1024)

        cli = HelperClient(binary, "en", frames)
        cli.send({"op": "hello", "version": 1, "frames": str(frames)})
        assert cli.recv()["op"] == "hello"

        # 1. Padding checks
        for scale, radius, aspect, mix, expected in [
            (1.0, 20.0, 1.0, 100.0, 22),
            (0.5, 20.0, 1.0, 100.0, 11),
            (2.0, 20.0, 1.0, 100.0, 44),
            (1.0, 256.0, 4.0, 100.0, 256),
            (1.0, 0.0, 1.0, 100.0, 0),
            (1.0, 20.0, 1.0, 0.0, 0),
        ]:
            fl = default_flat()
            fl[I_RADIUS] = radius
            fl[I_ASPECT] = aspect
            fl[I_MIX] = mix
            cli.send({"op": "padding", "effect": EFFECT_ID, "instance": 1, "time": 0.0, "scale": scale, "layer_size": [1920, 1080], "flat": fl, "texts": []})
            pad = cli.recv()
            assert pad["op"] == "padding" and pad["pixels"] == expected, f"scale={scale} r={radius} asp={aspect} mix={mix}: got {pad}, expected {expected}"
        print("[PASS] padding scaling, aspect ratio, 256px cap, zero when radius=0 or mix=0")

        # 2. Circle vs Hexagon bokeh visuals on starfield
        w, h = 256, 256
        stars = make_starfield(w, h)
        write_png(OUT_DIR / "bokeh_input.png", w, h, stars)

        fl_circ = default_flat()
        fl_circ[I_RADIUS] = 22.0
        fl_circ[I_BLADES] = 0.0
        fl_circ[I_ROUNDNESS] = 0.0
        fl_circ[I_QUALITY] = 2.0
        fl_circ[I_HI_THRESH] = 65.0
        fl_circ[I_HI_GAIN] = 250.0
        out_circ = render_once(cli, 0, w, h, stars, fl_circ, instance=2)
        write_png(OUT_DIR / "bokeh_circle.png", w, h, out_circ, gain=3.0)

        fl_hex = list(fl_circ)
        fl_hex[I_BLADES] = 6.0
        fl_hex[I_ROTATION] = 15.0
        out_hex = render_once(cli, 0, w, h, stars, fl_hex, instance=3)
        write_png(OUT_DIR / "bokeh_hex.png", w, h, out_hex, gain=3.0)

        max_shape_diff = max(abs(a - b) for a, b in zip(out_circ, out_hex))
        assert max_shape_diff > 1e-3, f"circle vs hex too similar: {max_shape_diff}"
        print(f"[PASS] circle vs hexagonal bokeh differ (max_diff={max_shape_diff:.4f})")

        # 3. Ring edge spherical aberration
        fl_ring = list(fl_circ)
        fl_ring[I_RING] = 100.0
        fl_ring[I_HI_GAIN] = 0.0
        out_ring = render_once(cli, 0, w, h, stars, fl_ring, instance=4)
        write_png(OUT_DIR / "bokeh_ring.png", w, h, out_ring, gain=4.0)

        fl_flat_disk = list(fl_ring)
        fl_flat_disk[I_RING] = 0.0
        out_flat_disk = render_once(cli, 0, w, h, stars, fl_flat_disk, instance=5)
        cx, cy = w // 2, h // 2
        c_idx = (cy * w + cx) * 4
        r_idx = (cy * w + (cx + 20)) * 4
        flat_ratio = out_flat_disk[r_idx] / max(out_flat_disk[c_idx], 1e-8)
        ring_ratio = out_ring[r_idx] / max(out_ring[c_idx], 1e-8)
        assert ring_ratio > flat_ratio * 2.0, f"ring_ratio={ring_ratio:.3f} vs flat_ratio={flat_ratio:.3f}"
        print(f"[PASS] ring edge bright rim (ring_ratio={ring_ratio:.2f} vs flat_ratio={flat_ratio:.2f})")

        # 4. Anamorphic stretch
        fl_ana = list(fl_hex)
        fl_ana[I_ASPECT] = 3.0
        fl_ana[I_BLADES] = 0.0
        out_ana = render_once(cli, 0, w, h, stars, fl_ana, instance=6)
        write_png(OUT_DIR / "bokeh_anamorphic.png", w, h, out_ana, gain=3.0)
        assert out_ana[(cy * w + (cx + 30)) * 4] > out_ana[((cy + 30) * w + cx) * 4] * 2.0
        print("[PASS] anamorphic aspect ratio stretches horizontal bokeh")

        # 5. Highlight bloom orbs & flat midtone energy conservation
        imp_w, imp_h = 96, 96
        imp = [0.0] * (imp_w * imp_h * 4)
        imp[(48 * imp_w + 48) * 4 : (48 * imp_w + 48) * 4 + 4] = [1.0, 0.9, 0.8, 1.0]
        fl_nogain = default_flat()
        fl_nogain[I_RADIUS] = 12.0
        fl_nogain[I_HI_THRESH] = 70.0
        fl_nogain[I_HI_GAIN] = 0.0
        fl_gain = list(fl_nogain)
        fl_gain[I_HI_GAIN] = 350.0
        o_ng = render_once(cli, 0, imp_w, imp_h, imp, fl_nogain, instance=7)
        o_g = render_once(cli, 0, imp_w, imp_h, imp, fl_gain, instance=8)
        ci = (48 * imp_w + 48) * 4
        assert o_g[ci] > o_ng[ci] * 3.0
        assert abs(o_g[ci + 3] - o_ng[ci + 3]) < 1e-6
        # Check alpha expanded into padding around the single impulse
        assert o_g[(48 * imp_w + 56) * 4 + 3] > 0.0

        mid = [0.42, 0.35, 0.28, 1.0] * (imp_w * imp_h)
        o_mid = render_once(cli, 0, imp_w, imp_h, mid, fl_gain, instance=9)
        for ch in range(4):
            assert abs(o_mid[ci + ch] - mid[ci + ch]) < 1e-4
        print("[PASS] highlight bloom orbs, alpha expansion, and flat midtone energy conservation")

        # 6. mix=0 bit-exact identity (no layer_input even when mask_layer=5)
        fl_id = default_flat()
        fl_id[I_MASK_LAYER] = 5.0
        fl_id[I_MIX] = 0.0
        o_id = render_once(cli, 0, imp_w, imp_h, imp, fl_id, instance=10)
        for a, b in zip(imp, o_id):
            assert struct.pack("<f", a) == struct.pack("<f", b)
        print("[PASS] mix=0 bit-exact identity & skips mask callback")

        # 7. NaN / Inf safety
        bad = [0.0] * (32 * 32 * 4)
        bad[0:4] = [math.nan, math.inf, -math.inf, 1.0]
        bad[4:8] = [1e20, 1e20, 1e20, 0.0]
        bad[16:20] = [2.0, math.nan, 0.5, 0.5]
        o_bad = render_once(cli, 0, 32, 32, bad, default_flat(), instance=11)
        assert all(math.isfinite(v) for v in o_bad)
        print("[PASS] NaN/Inf and transparent garbage sanitization")

        # 8. Mocked layer_input callback + nested Render/Padding/Ping + invert + None fallback
        mw, mh = 128, 64
        two_dots = [0.0] * (mw * mh * 4)
        il = (32 * mw + 32) * 4
        ir = (32 * mw + 96) * 4
        two_dots[il : il + 4] = [1.0, 1.0, 1.0, 1.0]
        two_dots[ir : ir + 4] = [1.0, 1.0, 1.0, 1.0]
        mask_buf = []
        for y in range(mh):
            for x in range(mw):
                v = 1.0 if x >= mw // 2 else 0.0
                mask_buf.extend([v, v, v, 1.0])

        outer_off = 0
        nested_off = 4 * 1024 * 1024
        mask_off = 8 * 1024 * 1024
        cli.write_frame(outer_off, two_dots)
        cli.write_frame(nested_off, two_dots)
        cli.write_frame(mask_off, mask_buf)

        fl_mask = default_flat()
        fl_mask[I_RADIUS] = 10.0
        fl_mask[I_BLADES] = 0.0
        fl_mask[I_HI_GAIN] = 0.0
        fl_mask[I_MASK_LAYER] = 4.0
        fl_mask[I_QUALITY] = 2.0

        cli.send({
            "op": "render",
            "effect": EFFECT_ID,
            "instance": 20,
            "time": 1.0,
            "frame": {"offset": outer_off, "width": mw, "height": mh, "origin": [0, 0], "scale": 1.0},
            "layer_size": [mw, mh],
            "flat": fl_mask,
            "texts": [],
        })
        cb = cli.recv()
        assert cb["op"] == "layer_input" and cb["param"] == "mask_layer" and abs(cb["time"] - 1.0) < 1e-9

        # Serve ping, padding, and nested render while helper waits for layer image
        cli.send({"op": "ping"})
        assert cli.recv()["op"] == "pong"

        nested_flat = default_flat()
        nested_flat[I_RADIUS] = 8.0
        nested_flat[I_HI_GAIN] = 0.0
        cli.send({"op": "padding", "effect": EFFECT_ID, "instance": 21, "time": 1.0, "scale": 1.0, "layer_size": [mw, mh], "flat": nested_flat, "texts": []})
        npad = cli.recv()
        assert npad["op"] == "padding" and npad["pixels"] == 10

        cli.send({
            "op": "render",
            "effect": EFFECT_ID,
            "instance": 21,
            "time": 1.0,
            "frame": {"offset": nested_off, "width": mw, "height": mh, "origin": [0, 0], "scale": 1.0},
            "layer_size": [mw, mh],
            "flat": nested_flat,
            "texts": [],
        })
        assert cli.recv()["op"] == "done"
        nested_out = cli.read_frame(nested_off, mw, mh)
        assert nested_out[il] < 0.2 and nested_out[ir] < 0.2, "nested render did not blur"

        # Now return the mask image
        cli.send({
            "op": "image",
            "image": {"offset": mask_off, "width": mw, "height": mh, "origin": [0, 0], "scale": 1.0},
        })
        assert cli.recv()["op"] == "done"
        masked_out = cli.read_frame(outer_off, mw, mh)
        assert abs(masked_out[il] - 1.0) < 1e-5, f"left should stay sharp: {masked_out[il]}"
        assert masked_out[ir] < 0.2, f"right should blur: {masked_out[ir]}"
        write_png(OUT_DIR / "bokeh_masked.png", mw, mh, masked_out, gain=4.0)

        # Test invert_mask = true
        fl_inv = list(fl_mask)
        fl_inv[I_INVERT_MASK] = 1.0
        cli.write_frame(outer_off, two_dots)
        cli.send({
            "op": "render",
            "effect": EFFECT_ID,
            "instance": 22,
            "time": 1.5,
            "frame": {"offset": outer_off, "width": mw, "height": mh, "origin": [0, 0], "scale": 1.0},
            "layer_size": [mw, mh],
            "flat": fl_inv,
            "texts": [],
        })
        assert cli.recv()["op"] == "layer_input"
        cli.send({"op": "image", "image": {"offset": mask_off, "width": mw, "height": mh, "origin": [0, 0], "scale": 1.0}})
        assert cli.recv()["op"] == "done"
        inv_out = cli.read_frame(outer_off, mw, mh)
        assert inv_out[il] < 0.2 and abs(inv_out[ir] - 1.0) < 1e-5

        # Test image: null fallback to uniform blur
        cli.write_frame(outer_off, two_dots)
        cli.send({
            "op": "render",
            "effect": EFFECT_ID,
            "instance": 23,
            "time": 2.0,
            "frame": {"offset": outer_off, "width": mw, "height": mh, "origin": [0, 0], "scale": 1.0},
            "layer_size": [mw, mh],
            "flat": fl_mask,
            "texts": [],
        })
        assert cli.recv()["op"] == "layer_input"
        cli.send({"op": "image", "image": None})
        assert cli.recv()["op"] == "done"
        fb_out = cli.read_frame(outer_off, mw, mh)
        assert fb_out[il] < 0.2 and fb_out[ir] < 0.2
        print("[PASS] layer_input callback, nested render/padding/ping, invert_mask, and None fallback")

        # 9. 1080p performance benchmark (Fast / Medium / High)
        bw, bh = 1920, 1080
        buf = [0.0] * (bw * bh * 4)
        # Put a small grid of highlights without slow Python per-pixel init
        row_chunk = struct.pack(f"<{bw * 4}f", *([0.05, 0.05, 0.08, 1.0] * bw))
        with open(frames, "r+b") as f:
            f.seek(0)
            for _ in range(bh):
                f.write(row_chunk)
            # Single center highlight block
            dot = struct.pack("<4f", 1.0, 0.9, 0.7, 1.0)
            for y in range(bh // 2 - 4, bh // 2 + 4):
                f.seek((y * bw + bw // 2 - 4) * 16)
                for _ in range(8):
                    f.write(dot)

        for q_idx, q_name in [(0, "Fast"), (1, "Medium"), (2, "High")]:
            fl_q = default_flat()
            fl_q[I_QUALITY] = float(q_idx)
            fl_q[I_RADIUS] = 24.0
            t0 = time.perf_counter()
            cli.send({
                "op": "render",
                "effect": EFFECT_ID,
                "instance": 30 + q_idx,
                "time": 0.0,
                "frame": {"offset": 0, "width": bw, "height": bh, "origin": [0, 0], "scale": 1.0},
                "layer_size": [bw, bh],
                "flat": fl_q,
                "texts": [],
            })
            assert cli.recv()["op"] == "done"
            ms = (time.perf_counter() - t0) * 1000.0
            print(f"[PASS] 1080p radius=24 quality={q_name}: {ms:.1f} ms")

        cli.close()
    finally:
        frames.unlink(missing_ok=True)


def test_effectcraft_cli_e2e(binary: Path) -> None:
    if not EC_CLI.is_file():
        raise RuntimeError(f"effectcraft-cli not found at {EC_CLI}")
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    out_base = OUT_DIR / "e2e_bokeh.png"
    expected_out = OUT_DIR / "e2e_bokeh_00000.png"
    out_base.unlink(missing_ok=True)
    expected_out.unlink(missing_ok=True)

    commands = [
        {"command": "comp.new", "params": {"name": "BokehTest", "width": 320, "height": 240, "frameRate": 30, "duration": 1.0, "background": "#080b12"}},
        {"command": "layer.newShape", "params": {"kind": "ellipse", "name": "LightOrb", "size": [18, 18], "fill": "#fff4d6", "position": [160, 120]}},
        {"command": "effect.apply", "params": {"effect": EFFECT_ID}},
        {"command": "renderQueue.add", "params": {"format": "png", "output": str(out_base), "timeSpan": "custom", "start": 0.0, "end": 0.034}},
        {"command": "renderQueue.render", "params": {"wait": True}},
    ]
    env = os.environ.copy()
    env["EFFECTCRAFT_HELPERS"] = "1"
    env["EFFECTCRAFT_HELPER_PATH"] = str(binary)
    proc = subprocess.run(
        [str(EC_CLI), "run", "--commands", "-"],
        input=json.dumps(commands),
        text=True,
        capture_output=True,
        env=env,
        timeout=60,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"effectcraft-cli failed (rc={proc.returncode}):\nstdout={proc.stdout}\nstderr={proc.stderr}")

    rendered = expected_out if expected_out.is_file() else out_base
    assert rendered.is_file() and rendered.stat().st_size > 100, f"missing/empty rendered PNG: {rendered}\nstdout={proc.stdout}\nstderr={proc.stderr}"

    w, h, rgba = read_png_rgba(rendered)
    assert (w, h) == (320, 240), f"unexpected size {w}x{h}"
    # Verify the 18x18 dot (radius 9) expanded outward with bokeh blur (check pixel at dx=16 from center).
    far_idx = (120 * w + 176) * 4
    bg_idx = (10 * w + 10) * 4
    assert rgba[far_idx] > rgba[bg_idx] + 5, f"expected bokeh spread at dx=16: far={list(rgba[far_idx:far_idx+4])}, bg={list(rgba[bg_idx:bg_idx+4])}"
    print(f"[PASS] effectcraft-cli E2E render: {rendered} ({rendered.stat().st_size} bytes, {w}x{h}, far_r={rgba[far_idx]} > bg_r={rgba[bg_idx]})")


def main() -> int:
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} <path-to-effectcraft-helper-mos-bokeh>", file=sys.stderr)
        return 2
    binary = Path(sys.argv[1]).resolve()
    if not binary.is_file():
        print(f"helper binary not found: {binary}", file=sys.stderr)
        return 2

    test_describe_bilingual(binary)
    test_padding_and_renders(binary)
    test_effectcraft_cli_e2e(binary)
    print("ALL TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
