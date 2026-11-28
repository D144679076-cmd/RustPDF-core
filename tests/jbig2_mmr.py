#!/usr/bin/env python3
"""MMR (T.6) encoder helpers for JBIG2 fixtures (split out of gen_jbig2_fixtures.py).

Recovers the T.4 code tables from tests/ccitt-reference.js (pdf.js) and
encodes bitmaps as full-line HORZ codes (always legal in 2D mode).
"""
import os, re
HERE = os.path.dirname(os.path.abspath(__file__))
# ---- T.4 code tables (recovered exactly like gen_ccitt_fixtures.py) ----
SRC = os.path.join(HERE, "ccitt-reference.js")
VALUES = {"ccittEOL": -2, "ccittEOF": -1, "twoDimPass": 0, "twoDimHoriz": 1,
          "twoDimVert0": 2, "twoDimVertR1": 3, "twoDimVertL1": 4,
          "twoDimVertR2": 5, "twoDimVertL2": 6, "twoDimVertR3": 7, "twoDimVertL3": 8}

def table(name):
    m = re.search(r"const %s = \[(.*?)\n\];" % name, open(SRC).read(), re.S)
    def i(t):
        t = t.strip()
        return int(t) if t.lstrip("-").isdigit() else VALUES[t]
    return [(i(a), i(b)) for a, b in re.findall(r"\[\s*([^,\[\]]+)\s*,\s*([^,\[\]]+)\s*\]", m.group(1))]

W1, W2 = table("whiteTable1"), table("whiteTable2")
B1, B2, B3 = table("blackTable1"), table("blackTable2"), table("blackTable3")

def simulate_lookup_white(code12):
    if code12 >> 5 == 0:
        return W1[code12]
    return W2[code12 >> 3]

def simulate_lookup_black(code13):
    if code13 >> 7 == 0:
        return B1[code13]
    if code13 >> 9 == 0 and code13 >> 7 != 0:
        return B2[(code13 >> 1) - 64]
    return B3[code13 >> 7]

def brute_force(lookup, max_bits):
    out = {}
    for L in range(1, max_bits + 1):
        for c in range(1 << L):
            bits_val, run = lookup(c << (max_bits - L))
            if bits_val == L and run >= 0:
                out.setdefault(run, (L, c))
    return out

WHITE = brute_force(simulate_lookup_white, 12)
BLACK = brute_force(simulate_lookup_black, 13)

def bits(v, m):
    L, c = m[v]
    return format(c, "b").zfill(L)

assert bits(0, WHITE) == "00110101"
assert bits(0, BLACK) == "0000110111"

class BitW:
    def __init__(self):
        self.s = ""
    def w(self, b):
        self.s += b
    def bytes(self):
        s = self.s + "0" * ((-len(self.s)) % 8)
        return bytes(int(s[i:i+8], 2) for i in range(0, len(s), 8))

HORZ, V0 = "001", "1"

def wrun(bw, n):
    while n >= 64:
        mk = max(v for v in (64, 128, 256, 512, 1024, 1728) if v in WHITE and v <= n)
        bw.w(bits(mk, WHITE)); n -= mk
    bw.w(bits(n, WHITE))

def brun(bw, n):
    while n >= 64:
        mk = max(v for v in (64, 128, 256, 512, 1024, 1728) if v in BLACK and v <= n)
        bw.w(bits(mk, BLACK)); n -= mk
    bw.w(bits(n, BLACK))

def encode_row_horz(bw, row):
    """Encode one row as full-line HORZ codes (legal in 2D mode regardless
    of the reference line)."""
    runs = []
    color = 0
    n = 0
    for p in row:
        if p == color:
            n += 1
        else:
            runs.append((color, n))
            color = p
            n = 1
    runs.append((color, n))
    i = 0
    while i < len(runs):
        c, n = runs[i]
        if c == 0:
            wn = n
            bn = runs[i + 1][1] if i + 1 < len(runs) else 0
            i += 2
        else:
            wn = 0
            bn = n
            i += 1
        bw.w(HORZ)
        wrun(bw, wn)
        brun(bw, bn)

def encode_mmr_rows(rows):
    bw = BitW()
    for row in rows:
        encode_row_horz(bw, row)
    return bw.bytes()

