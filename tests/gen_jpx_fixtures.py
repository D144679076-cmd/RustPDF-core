#!/usr/bin/env python3
"""Generate JPEG 2000 test fixtures with glymur (independent OpenJPEG
encoder) plus reference decodes for pixel-parity tests.

Outputs into tests/fixtures/:
  jpx_gray_64.j2k / jpx_gray_64.raw    — 64x64 8-bit gray (raw = rows, MSB..)
  jpx_rgb_64.j2k  / jpx_rgb_64.raw     — 64x64 8-bit RGB
  jpx_gray_tiles.j2k / jpx_gray_tiles.raw — 128x64 gray, two 64x64 tiles
  jpx_gray_64_lossy / jpx_rgb_64_lossy — irreversible 9-7 (parity <= 2)

Phase F fixtures:
  jpx_precincts.*  — multi-precinct partitions (PPx=PPy=3) + PLT markers
  jpx_bypass.*     — LAZY (BYPASS) + SEGSYM code-block styles
  jpx_prog_{rlcp,rpcl,pcrl,cprl}.* — progression orders over a
                     multi-precinct grid (PPx=PPy=4)
  jpx_roi.*        — RGN marker injected (OpenJPEG has no ROI encoder; the
                     reference decode runs through OpenJPEG's ROI *decoder*)
  jpx_flat_sparse.* — mostly-flat image: empty code blocks next to
                     populated ones

Requires: pip install glymur numpy (with system openjp2).
"""

import os
import sys

import numpy as np

try:
    import glymur  # noqa: F401  (openjp2 is auto-located)
except Exception as e:  # pragma: no cover
    sys.exit(f"glymur/openjp2 unavailable: {e}")

HERE = os.path.dirname(os.path.abspath(__file__))
FIX = os.path.join(HERE, "fixtures")
os.makedirs(FIX, exist_ok=True)


def write_case(name, arr, numres=3, tiles=None, irreversible=False, **opts):
    """Write a raw-codestream (.j2k) fixture + reference decode.

    `opts` are forwarded to glymur.Jp2k (prog, psizes, modesw, plt, ...).
    """
    path = os.path.join(FIX, name + ".j2k")
    if os.path.exists(path):
        os.unlink(path)
    j = glymur.Jp2k(path, data=arr, numres=numres,
                    tilesize=tiles or arr.shape[:2],
                    irreversible=irreversible, **opts)
    # re-read for the reference decode (independent roundtrip through openjp2)
    back = j[:]
    if back.dtype != arr.dtype or back.shape != arr.shape:
        back = np.asarray(back).reshape(arr.shape)
    raw_path = os.path.join(FIX, name + ".raw")
    back.tofile(raw_path)
    print(f"{name}: {arr.shape} {arr.dtype} -> {path} ({os.path.getsize(path)} B),"
          f" ref {raw_path} ({os.path.getsize(raw_path)} B), opts={opts}")


def write_roi_case(name, arr, numres=2, roishift=2):
    """Encode without ROI (OpenJPEG/glymur have no ROI encoder), inject an
    `RGN` maxshift marker into the main header, then decode the result
    through OpenJPEG — its ROI *decoder* — for the reference pixels."""
    path = os.path.join(FIX, name + ".j2k")
    if os.path.exists(path):
        os.unlink(path)
    glymur.Jp2k(path, data=arr, numres=numres, tilesize=arr.shape[:2])
    with open(path, "rb") as f:
        data = f.read()
    sot = data.find(bytes([0xFF, 0x90]))
    if sot < 0:
        sys.exit("SOT not found for ROI injection")
    # RGN: Lrgn=5, Crgn=0, Srgn=0 (maxshift), SPrgn=roishift
    rgn = bytes([0xFF, 0x5E, 0x00, 0x05, 0x00, 0x00, roishift])
    data = data[:sot] + rgn + data[sot:]
    with open(path, "wb") as f:
        f.write(data)
    back = np.asarray(glymur.Jp2k(path)[:]).reshape(arr.shape)
    raw_path = os.path.join(FIX, name + ".raw")
    back.tofile(raw_path)
    print(f"{name}: {arr.shape} {arr.dtype} -> {path} ({os.path.getsize(path)} B),"
          f" ref {raw_path} ({os.path.getsize(raw_path)} B), roishift={roishift}")


def cod_cblksty(name):
    """Print Scod/cblksty of the fixture's COD marker (sanity for modesw)."""
    with open(os.path.join(FIX, name + ".j2k"), "rb") as f:
        d = f.read()
    pos = d.find(bytes([0xFF, 0x52]))
    scod = d[pos + 4]
    cblksty = d[pos + 4 + 9]  # SPcod: Scod, prog, layers, mct, decomps,
                              # cbw, cbh, cblksty, transform[, precincts]
    print(f"  {name}: Scod={scod:#04x} cblksty={cblksty:#04x}")


def main():
    rng = np.random.default_rng(20261111)

    gray = rng.integers(0, 256, size=(64, 64), dtype=np.uint8)
    write_case("jpx_gray_64", gray)

    rgb = rng.integers(0, 256, size=(64, 64, 3), dtype=np.uint8)
    write_case("jpx_rgb_64", rgb)

    tiled = rng.integers(0, 256, size=(128, 64), dtype=np.uint8)
    write_case("jpx_gray_tiles", tiled, tiles=(64, 64))

    # Lossy 9-7 irreversible (scalar expounded quantization + ICT for RGB).
    gray_l = rng.integers(0, 256, size=(64, 64), dtype=np.uint8)
    write_case("jpx_gray_64_lossy", gray_l, irreversible=True)

    rgb_l = rng.integers(0, 256, size=(64, 64, 3), dtype=np.uint8)
    write_case("jpx_rgb_64_lossy", rgb_l, irreversible=True)

    # Phase F: precinct partitions (Scod bit 0) — 8x8-sample precincts at
    # every resolution (84 precincts total) + PLT packet-length markers in
    # the tile-part header. glymur takes precinct SIZES (psizes[0] = highest
    # resolution) and demands highest-res precinct >= 2x code block, hence
    # the small 4x4 code blocks.
    precinct = rng.integers(0, 256, size=(64, 64), dtype=np.uint8)
    write_case("jpx_precincts", precinct, numres=3, cbsize=(4, 4),
               psizes=[(8, 8), (8, 8), (8, 8)], plt=True)
    cod_cblksty("jpx_precincts")

    # BYPASS (LAZY) + SEGSYM code-block styles (T1 raw passes).
    bypass = rng.integers(0, 256, size=(64, 64), dtype=np.uint8)
    write_case("jpx_bypass", bypass, numres=3, modesw=0x01 | 0x20)
    cod_cblksty("jpx_bypass")

    # Progression orders over a multi-precinct grid (8x8 precincts).
    prog_src = rng.integers(0, 256, size=(64, 64), dtype=np.uint8)
    for order in ["RLCP", "RPCL", "PCRL", "CPRL"]:
        write_case(f"jpx_prog_{order.lower()}", prog_src, numres=3,
                   prog=order, cbsize=(4, 4),
                   psizes=[(8, 8), (8, 8), (8, 8)])

    # ROI: RGN marker injected into the main header; reference decode runs
    # through OpenJPEG's ROI decoder (maxshift inverse).
    roi = rng.integers(0, 256, size=(16, 16), dtype=np.uint8)
    write_roi_case("jpx_roi", roi, numres=2, roishift=2)

    # Mostly flat (128) with a small bright square: after the wavelet
    # transform most code blocks are empty, a few are populated.
    flat = np.full((64, 64), 128, dtype=np.uint8)
    flat[28:36, 28:36] = 255
    write_case("jpx_flat_sparse", flat, numres=3)


if __name__ == "__main__":
    main()
