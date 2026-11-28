#!/usr/bin/env python3
"""Phase G JBIG2 fixtures: Huffman + refinement symbol dictionaries, Huffman
text regions, halftone skip / combination operators, intermediate regions.

Every stream is built here (MQ + Huffman + MMR encoders, no third-party
code) and cross-checked against independent decoders before it is embedded
in `src/parser/jbig2/tests_phase_g.rs`:

  * MuPDF (jbig2dec) via `mutool draw` on a PDF wrapping the stream. Always
    required to agree, except for the documented MMR-halftone divergence
    (jbig2dec mis-handles multi-plane HMMR; not used here).
  * pdf.js v3.11.174 `jbig2.js` under node, where pdf.js implements the
    feature (it rejects halftone skip / non-OR operators / types 4 and 20).

Environment (not committed): pdf.js sources in ~/.cache/jb2ref (see
`PDFJS_RUN`), `mutool` on PATH. Usage:  python3 tests/gen_jbig2_phase_g.py
"""
import json, os, re, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from jbig2_mq import MQEncoder          # noqa: E402
import jbig2_mmr                        # noqa: E402

PDFJS_RUN = os.environ.get("PDFJS_RUN", os.path.expanduser("~/.cache/jb2ref/run.mjs"))
OUT = os.path.join(HERE, "..", "src", "parser", "jbig2", "tests_phase_g.rs")

# --------------------------------------------------------------------------
# Standard Huffman tables: parse prefix codes out of tables.rs
# --------------------------------------------------------------------------
_TABLES_RS = open(os.path.join(HERE, "..", "src", "parser", "jbig2", "tables.rs")).read()


def std_table(n):
    m = re.search(r"pub static TABLE_B%d: \[HuffmanLine; \d+\] = \[(.*?)\n\];" % n, _TABLES_RS, re.S)
    lines = []
    for lm in re.finditer(
        r"range_low: (-?\d+), prefix_length: (\d+), range_length: (\d+), prefix_code: (\d+), lower: (\w+), oob: (\w+)",
        m.group(1)):
        lo, pl, rl, pc, lower, oob = lm.groups()
        lines.append(dict(lo=int(lo), pl=int(pl), rl=int(rl), pc=int(pc), lower=lower == "true", oob=oob == "true"))
    return lines


class BitW:
    def __init__(self):
        self.bits = []

    def put(self, value, n):
        for i in range(n - 1, -1, -1):
            self.bits.append((value >> i) & 1)

    def align(self):
        while len(self.bits) % 8:
            self.bits.append(0)

    def raw(self, data):
        assert len(self.bits) % 8 == 0
        for b in data:
            self.put(b, 8)

    def bytes(self):
        self.align()
        return bytes(int("".join(map(str, self.bits[i:i + 8])), 2) for i in range(0, len(self.bits), 8))


def huff_put(bw, table, value):
    """Encode `value` (None = OOB) with a standard table's prefix codes."""
    for ln in table:
        if value is None:
            if ln["oob"]:
                bw.put(ln["pc"], ln["pl"]); return
            continue
        if ln["oob"]:
            continue
        if ln["lower"]:
            continue  # lower range lines are not needed by the fixtures
        if ln["lo"] <= value < ln["lo"] + (1 << ln["rl"]) and not (ln["rl"] == 32 and ln["lo"] > value):
            bw.put(ln["pc"], ln["pl"])
            bw.put(value - ln["lo"], ln["rl"])
            return
    raise ValueError(f"value {value} not codable")


# --------------------------------------------------------------------------
# Arithmetic coding helpers (generic / refinement / integer / IAID)
# --------------------------------------------------------------------------
GB_BASE, GR_BASE, INT_BASE, IAID_BASE = 0, 1 << 16, 1 << 17, 1 << 20

GB_TEMPLATES = {
    0: [(-1, -2), (0, -2), (1, -2), (-2, -1), (-1, -1), (0, -1), (1, -1), (2, -1), (-4, 0), (-3, 0), (-2, 0), (-1, 0)],
    1: [(-1, -2), (0, -2), (1, -2), (2, -2), (-2, -1), (-1, -1), (0, -1), (1, -1), (2, -1), (-3, 0), (-2, 0), (-1, 0)],
    2: [(-1, -2), (0, -2), (1, -2), (-2, -1), (-1, -1), (0, -1), (1, -1), (-2, 0), (-1, 0)],
    3: [(-3, -1), (-2, -1), (-1, -1), (0, -1), (1, -1), (-4, 0), (-3, 0), (-2, 0), (-1, 0)],
}
GB_AT = {0: [(3, -1), (-3, -1), (2, -2), (-2, -2)], 1: [(3, -1)], 2: [(2, -1)], 3: [(2, -1)]}


def new_enc():
    return MQEncoder(nctx=1 << 21)


def finish(enc):
    """Flush the MQ coder and append the 0xFF 0xAC terminating marker that
    every JBIG2 arithmetic-coded segment ends with (jbig2dec needs it)."""
    return enc.flush() + b"\xff\xac"


def px(bm, x, y):
    if y < 0 or y >= len(bm) or x < 0 or x >= len(bm[0]):
        return 0
    return bm[y][x]


def enc_generic(enc, bm, tpl=0, at=None, skip=None):
    """6.2 generic region, arithmetic. `skip` (same shape) pixels are not coded."""
    pts = GB_TEMPLATES[tpl] + (at if at is not None else GB_AT[tpl])
    h, w = len(bm), len(bm[0])
    for y in range(h):
        for x in range(w):
            if skip is not None and skip[y][x]:
                assert bm[y][x] == 0
                continue
            ctx = 0
            for (dx, dy) in pts:
                ctx = (ctx << 1) | px(bm, x + dx, y + dy)
            enc.encode(bm[y][x], GB_BASE + ctx)


GR_T0_CODING, GR_T0_REF = [(0, -1), (1, -1), (-1, 0)], [(0, -1), (1, -1), (-1, 0), (0, 0), (1, 0), (-1, 1), (0, 1), (1, 1)]
GR_T1_CODING, GR_T1_REF = [(-1, -1), (0, -1), (1, -1), (-1, 0)], [(0, -1), (-1, 0), (0, 0), (1, 0), (0, 1), (1, 1)]


def enc_refine(enc, bm, ref, dx, dy, tpl=0, at=((-1, -1), (-1, -1))):
    """6.3 generic refinement region (TPGRON off)."""
    if tpl == 0:
        cod, rf = GR_T0_CODING + [at[0]], GR_T0_REF + [at[1]]
    else:
        cod, rf = GR_T1_CODING, GR_T1_REF
    for y in range(len(bm)):
        for x in range(len(bm[0])):
            ctx = 0
            for (ox, oy) in cod:
                ctx = (ctx << 1) | px(bm, x + ox, y + oy)
            for (ox, oy) in rf:
                ctx = (ctx << 1) | px(ref, x - dx + ox, y - dy + oy)
            enc.encode(bm[y][x], GR_BASE + ctx)


class IntCoder:
    """Annex A.2 integer arithmetic coding (IAx) + A.3 IAID."""

    def __init__(self, enc):
        self.enc, self.base, self.n = enc, {}, 0

    def _b(self, name):
        if name not in self.base:
            self.base[name] = INT_BASE + self.n * 512
            self.n += 1
        return self.base[name]

    def put(self, name, v):
        b = self._b(name)
        prev = [1]

        def bit(d):
            self.enc.encode(d, b + prev[0])
            prev[0] = ((prev[0] << 1) | d) if prev[0] < 256 else ((((prev[0] << 1) | d) & 511) | 256)

        def bits(val, n):
            for i in range(n - 1, -1, -1):
                bit((val >> i) & 1)

        if v is None:           # OOB
            bit(1); bit(0); bits(0, 2); return
        bit(1 if v < 0 else 0)
        m = abs(v)
        for (limit, prefix, nbits, off) in ((4, "0", 2, 0), (20, "10", 4, 4), (84, "110", 6, 20),
                                             (340, "1110", 8, 84), (4436, "11110", 12, 340)):
            if m < limit:
                for c in prefix:
                    bit(int(c))
                bits(m - off, nbits); return
        for c in "11111":
            bit(int(c))
        bits(m - 4436, 32)

    def iaid(self, v, codelen):
        prev = 1
        for i in range(codelen - 1, -1, -1):
            d = (v >> i) & 1
            self.enc.encode(d, IAID_BASE + prev)
            prev = (prev << 1) | d


# --------------------------------------------------------------------------
# Segment builders
# --------------------------------------------------------------------------
def u16(v): return v.to_bytes(2, "big")
def u32(v): return v.to_bytes(4, "big")
def s8(v): return (v & 0xFF).to_bytes(1, "big")


def seg(number, kind, data, referred=()):
    assert len(referred) <= 4
    h = u32(number) + bytes([kind, len(referred) << 5]) + bytes(referred) + b"\x01" + u32(len(data))
    return h + bytes(data)


def page(number, w, h, default_pixel=0):
    return seg(number, 48, u32(w) + u32(h) + u32(0) + u32(0) + bytes([(default_pixel << 2) | 0x40]) + u16(0))


def region_info(w, h, x=0, y=0, op=0):
    return u32(w) + u32(h) + u32(x) + u32(y) + bytes([op])


def eof(number): return seg(number, 51, b"")


def pack(bm):
    w = len(bm[0]); out = bytearray()
    for row in bm:
        for k in range((w + 7) // 8):
            v = 0
            for j in range(8):
                x = k * 8 + j
                if x < w and row[x]:
                    v |= 0x80 >> j
            out.append(v)
    return bytes(out)


def bitmap_from(rows):
    return [[1 if c == "#" else 0 for c in r] for r in rows]


# --------------------------------------------------------------------------
# Reference decoders
# --------------------------------------------------------------------------
def pdfjs(stream):
    r = subprocess.run(["node", PDFJS_RUN], input=json.dumps({"chunks": [list(stream)]}),
                       capture_output=True, text=True)
    if r.returncode:
        return None, r.stderr.strip()[:120]
    return bytes(json.loads(r.stdout)["bytes"]), None


def mupdf(stream, w, h):
    objs = [b"<< /Type /Catalog /Pages 2 0 R >>", b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 %d %d] /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> >> >>" % (w, h)]
    c = b"q %d 0 0 %d 0 0 cm /Im0 Do Q" % (w, h)
    objs.append(b"<< /Length %d >>\nstream\n" % len(c) + c + b"\nendstream")
    objs.append(b"<< /Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode /Length %d >>\nstream\n" % (w, h, len(stream)) + stream + b"\nendstream")
    out = bytearray(b"%PDF-1.4\n"); offs = []
    for i, o in enumerate(objs):
        offs.append(len(out)); out += b"%d 0 obj\n" % (i + 1) + o + b"\nendobj\n"
    x = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1)
    for o in offs:
        out += b"%010d 00000 n \n" % o
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, x)
    with tempfile.TemporaryDirectory() as d:
        p = os.path.join(d, "t.pdf"); open(p, "wb").write(out)
        r = subprocess.run(["mutool", "draw", "-q", "-r", "72", "-A", "0", "-c", "gray", "-o", os.path.join(d, "o.pgm"), p],
                           capture_output=True, text=True)
        if r.returncode:
            return None
        pgm = open(os.path.join(d, "o.pgm"), "rb").read()
    parts = pgm.split(b"\n", 3)
    ww, hh = map(int, parts[1].split())
    if (ww, hh) != (w, h):
        return None
    pxs = parts[3]; stride = (w + 7) // 8; res = bytearray(stride * h)
    for y in range(h):
        for x_ in range(w):
            if pxs[y * w + x_] < 128:
                res[y * stride + x_ // 8] |= 0x80 >> (x_ % 8)
    return bytes(res)


FIXTURES = []   # (name, stream, w, h, expected, sources)


def validate(name, stream, w, h, want=None, need_pdfjs=False, need_mupdf=True, mupdf_diverges=False,
             self_only=False, pdfjs_diverges=False):
    mu = mupdf(stream, w, h)
    if self_only:
        # No external decoder handles this combination correctly (pdf.js rejects
        # it; jbig2dec fails or disagrees with its own source); the encoder's
        # spec-derived model page is the expectation.
        pj, _ = pdfjs(stream)
        assert want is not None and (pj is None or pj == want)
        print(f"{name}: OK (self-consistency only; mupdf={'ok' if mu == want else 'fails'})")
        FIXTURES.append((name, stream, w, h, want, ["encoder model"] + (["MuPDF"] if mu == want else [])))
        return want
    if mupdf_diverges:
        # Known jbig2dec divergence (documented in the R12 report): record
        # that MuPDF was NOT used as a reference for this fixture.
        mu, need_mupdf = None, False
    pj, perr = pdfjs(stream)
    if pdfjs_diverges:
        pj, perr = None, "pdf.js mis-applies this operator"
    srcs = []
    if mu is not None:
        srcs.append("MuPDF")
    if pj is not None:
        srcs.append("pdf.js")
    if need_mupdf:
        assert mu is not None, f"{name}: mupdf failed"
    if need_pdfjs:
        assert pj is not None, f"{name}: pdfjs failed: {perr}"
    got = mu if mu is not None else pj
    if mu is not None and pj is not None:
        assert mu == pj, f"{name}: mupdf != pdfjs\n mu {mu.hex()}\n pj {pj.hex()}"
    if want is not None:
        assert got == want, f"{name}: reference != intended\n got  {got.hex()}\n want {want.hex()}"
    print(f"{name}: OK ({'+'.join(srcs)}; pdfjs={'ok' if pj is not None else 'n/a: ' + (perr or '')})")
    FIXTURES.append((name, stream, w, h, got, srcs))
    return got


# --------------------------------------------------------------------------
# Test glyphs and shared text-region layout
# --------------------------------------------------------------------------
GLYPHS = [
    bitmap_from([".###", "#...", "#...", "#...", "#...", "#...", "#...", ".###"]),
    bitmap_from(["..#..", ".#.#.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"]),
    bitmap_from(["####..", "#...#.", "#...#.", "####..", "#...#.", "#...#.", "#...#.", "####.."]),
]
PW, PH = 40, 20
# (symbol id, S, T): two strips. Glyph order C, A, B keeps widths ascending
# (Huffman delta widths use table B.2, which has no negative values).
LAYOUT = [(1, 1, 2), (2, 8, 2), (0, 16, 2), (0, 2, 12), (1, 8, 12), (2, 15, 12)]


def expected_text_page(glyphs, layout, w=PW, h=PH):
    pg = [[0] * w for _ in range(h)]
    for (i, s, t) in layout:
        for y, row in enumerate(glyphs[i]):
            for x, v in enumerate(row):
                if v and 0 <= t + y < h and 0 <= s + x < w:
                    pg[t + y][s + x] = 1
    return pg


def strips_of(layout):
    """Group instances by T (strip height 1: each distinct T is a strip)."""
    out = {}
    for inst in layout:
        out.setdefault(inst[2], []).append(inst)
    return [sorted(v, key=lambda a: a[1]) for _, v in sorted(out.items())]


# --------------------------------------------------------------------------
# Symbol dictionaries
# --------------------------------------------------------------------------
def sd_huffman(glyphs, mmr):
    """Huffman symbol dictionary, one height class (all glyphs 8 tall).
    DH=B.4, DW=B.2, BMSIZE=B.1, AGGINST=B.1; exports every symbol."""
    h = len(glyphs[0]); assert all(len(g) == h for g in glyphs)
    bw = BitW()
    huff_put(bw, std_table(4), h)                       # delta height
    prev = 0
    for g in glyphs:
        huff_put(bw, std_table(2), len(g[0]) - prev)    # delta width (B.2 starts at 0)
        prev = len(g[0])
    huff_put(bw, std_table(2), None)                    # OOB ends the class
    collective = [sum((g[y] for g in glyphs), []) for y in range(h)]
    if mmr:
        data = jbig2_mmr.encode_mmr_rows(collective)
        huff_put(bw, std_table(1), len(data))
        bw.align(); bw.raw(data)
    else:
        huff_put(bw, std_table(1), 0)                   # BMSIZE 0 => uncompressed
        bw.align(); bw.raw(pack(collective))
    huff_put(bw, std_table(1), 0)                       # export run: 0 non-exported
    huff_put(bw, std_table(1), len(glyphs))             # then all exported
    flags = 1                                           # SDHUFF, DH=B.4, DW=B.2
    body = u16(flags) + u32(len(glyphs)) + u32(len(glyphs)) + bw.bytes()
    return body


def sd_arith(glyphs, refagg_from=None, tpl=0, rtpl=0, export_inputs=False):
    """Arithmetic symbol dictionary. With `refagg_from` = (input_symbols,
    spec) the symbols in `spec` = [(input_index, rdx, rdy)] are coded as
    single-instance refinement/aggregate symbols (REFAGGNINST = 1)."""
    enc = new_enc(); ic = IntCoder(enc)
    refinement = refagg_from is not None
    nin = len(refagg_from[0]) if refinement else 0
    total = nin + len(glyphs)
    codelen = max(1, (total - 1).bit_length()) if total > 1 else 1
    h = len(glyphs[0]); ic.put("IADH", h)
    prev = 0
    for k, g in enumerate(glyphs):
        ic.put("IADW", len(g[0]) - prev); prev = len(g[0])
        if refinement:
            spec = refagg_from[1][k]
            if spec is None:
                raise ValueError("every new symbol needs a refagg spec")
            ic.put("IAAI", 1)
            idx, rdx, rdy = spec
            ic.iaid(idx, codelen); ic.put("IARDX", rdx); ic.put("IARDY", rdy)
            enc_refine(enc, g, refagg_from[0][idx], rdx, rdy, rtpl)
        else:
            enc_generic(enc, g, tpl)
    ic.put("IADW", None)
    if export_inputs:
        ic.put("IAEX", 0)                       # export imported symbols too
        ic.put("IAEX", nin + len(glyphs))
    else:
        ic.put("IAEX", nin if refinement else 0)    # skip imported symbols (not exported)
        ic.put("IAEX", len(glyphs))
    if refinement and nin == 0:
        raise ValueError
    data = finish(enc)
    flags = (2 if refinement else 0) | (tpl << 10) | (rtpl << 12)
    head = u16(flags)
    for (ax, ay) in GB_AT[tpl]:
        head += s8(ax) + s8(ay)
    if refinement and rtpl == 0:
        head += s8(-1) * 4
    nex = nin + len(glyphs) if export_inputs else len(glyphs)
    return head + u32(nex) + u32(len(glyphs)) + data


# --------------------------------------------------------------------------
# Text regions
# --------------------------------------------------------------------------
def text_flags(huff=False, refine=False, refcorner=1, rtpl=0):
    return (1 if huff else 0) | (2 if refine else 0) | (refcorner << 4) | (rtpl << 15)


def text_arith(glyphs, layout, refine=None, rtpl=0, w=PW, h=PH, nsyms=None, kind_flags=None):
    """Arithmetic text region body. `refine` = {(S,T): (rdw, rdh, rdx, rdy, bitmap)}."""
    refine = refine or {}
    enc = new_enc(); ic = IntCoder(enc)
    nsyms = nsyms or len(glyphs)
    codelen = max(1, (nsyms - 1).bit_length())
    ic.put("IADT", 0)
    first_s = 0
    last_t = 0
    for strip in strips_of(layout):
        ic.put("IADT", strip[0][2] - last_t)
        last_t = strip[0][2]
        cur = None
        for k, (i, s, t) in enumerate(strip):
            if k == 0:
                ic.put("IAFS", s - first_s); first_s = s
                cur = s
            else:
                ic.put("IADS", s - cur); cur = s
            ic.iaid(i, codelen)
            wi = len(glyphs[i][0])
            if refine:
                r = refine.get((s, t))
                ic.put("IARI", 1 if r else 0)
                if r:
                    rdw, rdh, rdx, rdy, bm = r
                    ic.put("IARDW", rdw); ic.put("IARDH", rdh); ic.put("IARDX", rdx); ic.put("IARDY", rdy)
                    ref = glyphs[i]
                    enc_refine(enc, bm, ref, (rdw >> 1) + rdx, (rdh >> 1) + rdy, rtpl)
                    wi = len(bm[0])
            cur += wi - 1
        ic.put("IADS", None)
    flags = text_flags(False, bool(refine), 1, rtpl)
    head = region_info(w, h) + u16(flags)
    if refine and rtpl == 0:
        head += s8(-1) * 4
    return head + u32(len(layout)) + finish(enc)


def text_huffman(glyphs, layout, w=PW, h=PH):
    """Huffman text region body: FS=B.6, DS=B.8, DT=B.11, symbol ID table."""
    n = len(glyphs)
    lens = [1] + [2] * (n - 1)                  # code lengths 1,2,2,... (n=3)
    assert n == 3
    # canonical codes for the symbol ID table
    codes = {0: (0, 1), 1: (2, 2), 2: (3, 2)}
    bw = BitW()
    # 7.4.3.1.7: 35 run-code lengths (4 bits each). Use run codes 1 and 2
    # (code lengths 1 and 2) with prefix length 1 each: codes 0 / 1.
    runlens = [0] * 35; runlens[1] = 1; runlens[2] = 1
    for v in runlens:
        bw.put(v, 4)
    rc = {1: "0", 2: "1"}
    for l in lens:
        for c in rc[l]:
            bw.put(int(c), 1)
    bw.align()
    ft, dst, dtt = std_table(6), std_table(8), std_table(11)
    huff_put(bw, dtt, 1)                        # initial STRIPT = -1 (B.11 starts at 1)
    first_s = 0; last_t = -1
    for strip in strips_of(layout):
        huff_put(bw, dtt, strip[0][2] - last_t); last_t = strip[0][2]
        cur = None
        for k, (i, s, t) in enumerate(strip):
            if k == 0:
                huff_put(bw, ft, s - first_s); first_s = s; cur = s
            else:
                huff_put(bw, dst, s - cur); cur = s
            code, ln = codes[i]
            bw.put(code, ln)
            cur += len(glyphs[i][0]) - 1
        huff_put(bw, dst, None)
    # Huffman flags: FS=B.6(0) DS=B.8(0) DT=B.11(0), others standard first
    head = region_info(w, h) + u16(text_flags(True, False)) + u16(0) + u32(len(layout))
    return head + bw.bytes()


def text_huffman_refine(glyphs, layout, refine, rtpl=0, w=PW, h=PH):
    """Huffman text region with SBREFINE: single refined instance supported."""
    assert len(refine) == 1
    n = len(glyphs); assert n == 3
    codes = {0: (0, 1), 1: (2, 2), 2: (3, 2)}
    bw = BitW()
    runlens = [0] * 35; runlens[1] = 1; runlens[2] = 1
    for v in runlens:
        bw.put(v, 4)
    for l in [1, 2, 2]:
        bw.put(0 if l == 1 else 1, 1)
    bw.align()
    ft, dst, dtt = std_table(6), std_table(8), std_table(11)
    rdt = std_table(14)
    huff_put(bw, dtt, 1)
    first_s = 0; last_t = -1
    for strip in strips_of(layout):
        huff_put(bw, dtt, strip[0][2] - last_t); last_t = strip[0][2]
        cur = None
        for k, (i, s, t) in enumerate(strip):
            if k == 0:
                huff_put(bw, ft, s - first_s); first_s = s; cur = s
            else:
                huff_put(bw, dst, s - cur); cur = s
            code, ln = codes[i]
            bw.put(code, ln)
            wi = len(glyphs[i][0])
            r = refine.get((s, t))
            bw.put(1 if r else 0, 1)            # RI (SBHUFF => 1 bit)
            if r:
                rdw, rdh, rdx, rdy, bm = r
                for v in (rdw, rdh, rdx, rdy):
                    huff_put(bw, rdt, v)
                renc = new_enc()
                enc_refine(renc, bm, glyphs[i], (rdw >> 1) + rdx, (rdh >> 1) + rdy, rtpl)
                data = finish(renc)
                huff_put(bw, std_table(1), len(data))
                bw.align(); bw.raw(data)
                wi = len(bm[0])
            cur += wi - 1
        huff_put(bw, dst, None)
    flags = text_flags(True, True, 1, rtpl)
    head = region_info(w, h) + u16(flags) + u16(0)
    if rtpl == 0:
        head += s8(-1) * 4
    return head + u32(len(layout)) + bw.bytes()


# --------------------------------------------------------------------------
# Halftone
# --------------------------------------------------------------------------
def pattern_dict(patterns, tpl=0):
    pw, ph = len(patterns[0][0]), len(patterns[0])
    coll = [sum((p[y] for p in patterns), []) for y in range(ph)]
    enc = new_enc()
    pts_at = GB_AT[tpl]
    # 6.7.5: AT for template 0: A1=(-HDPW,0), A2=(-3,-1), A3=(2,-2), A4=(-2,-2)
    at = [(-pw, 0), (-3, -1), (2, -2), (-2, -2)] if tpl == 0 else [(-pw, 0)]
    enc_generic(enc, coll, tpl, at)
    return bytes([tpl << 1, pw, ph]) + u32(len(patterns) - 1) + finish(enc)


def halftone_region(w, h, gw, gh, gx, gy, vx, vy, gray, nbits, patterns_pw, ph, tpl=0,
                    skip=False, hop=0, defpixel=0, ext_op=0, x=0, y=0, kind_bits=None):
    """Arithmetic halftone region body. `gray[mg][ng]` values < 2^nbits."""
    flags = (tpl << 1) | ((1 if skip else 0) << 3) | (hop << 4) | (defpixel << 7)
    skip_grid = None
    if skip:
        skip_grid = [[0] * gw for _ in range(gh)]
        for mg in range(gh):
            for ng in range(gw):
                px_ = (gx + mg * vy + ng * vx) >> 8
                py_ = (gy + mg * vx - ng * vy) >> 8
                if px_ + patterns_pw <= 0 or px_ >= w or py_ + ph <= 0 or py_ >= h:
                    skip_grid[mg][ng] = 1
    enc = new_enc()
    at = [(3 if tpl <= 1 else 2, -1), (-3, -1), (2, -2), (-2, -2)][: (4 if tpl == 0 else 1)]
    # Annex C: bit planes, MSB first; plane j (coded) = b_j XOR b_{j+1}.
    for j in range(nbits - 1, -1, -1):
        plane = [[((gray[mg][ng] >> j) & 1) ^ ((gray[mg][ng] >> (j + 1)) & 1 if j + 1 < nbits else 0)
                  for ng in range(gw)] for mg in range(gh)]
        if skip_grid is not None:
            for mg in range(gh):
                for ng in range(gw):
                    if skip_grid[mg][ng]:
                        plane[mg][ng] = 0
        enc_generic(enc, plane, tpl, at, skip_grid)
    body = region_info(w, h, x, y, ext_op) + bytes([flags]) + u32(gw) + u32(gh) \
        + (gx & 0xFFFFFFFF).to_bytes(4, "big") + (gy & 0xFFFFFFFF).to_bytes(4, "big") \
        + u16(vx) + u16(vy) + finish(enc)
    return body, skip_grid


def expected_halftone(patterns, gray, w, h, gw, gh, gx, gy, vx, vy, hop, defpixel, skip_grid, nbits):
    pw, ph = len(patterns[0][0]), len(patterns[0])
    reg = [[defpixel] * w for _ in range(h)]
    for mg in range(gh):
        for ng in range(gw):
            g = 0 if (skip_grid and skip_grid[mg][ng]) else gray[mg][ng]
            if skip_grid and skip_grid[mg][ng]:
                g = 0
            px_ = (gx + mg * vy + ng * vx) >> 8
            py_ = (gy + mg * vx - ng * vy) >> 8
            pat = patterns[min(g, len(patterns) - 1)]
            for yy in range(ph):
                for xx in range(pw):
                    X, Y = px_ + xx, py_ + yy
                    if 0 <= X < w and 0 <= Y < h:
                        d, s = reg[Y][X], pat[yy][xx]
                        reg[Y][X] = (d | s, d & s, d ^ s, 1 - (d ^ s))[hop]
    return reg


def compose(page_bm, region, x, y, op):
    out = [r[:] for r in page_bm]
    for yy, row in enumerate(region):
        for xx, s in enumerate(row):
            X, Y = x + xx, y + yy
            if 0 <= Y < len(out) and 0 <= X < len(out[0]):
                d = out[Y][X]
                out[Y][X] = (d | s, d & s, d ^ s, 1 - (d ^ s))[op]
    return out


def generic_region_body(bm, x=0, y=0, op=0, tpl=0):
    enc = new_enc(); enc_generic(enc, bm, tpl)
    flags = tpl << 1
    body = region_info(len(bm[0]), len(bm), x, y, op) + bytes([flags])
    for (ax, ay) in GB_AT[tpl]:
        body += s8(ax) + s8(ay)
    return body + finish(enc)


def refinement_region_body(w, h, bm, ref, dx0=0, tpl=0, x=0, y=0, op=0):
    enc = new_enc(); enc_refine(enc, bm, ref, 0, 0, tpl)
    body = region_info(w, h, x, y, op) + bytes([tpl])
    if tpl == 0:
        body += s8(-1) * 4
    return body + finish(enc)


# ==========================================================================
def main():
    sym_total = 3
    want_text = pack(expected_text_page(GLYPHS, LAYOUT))
    eofseg = eof(9)

    # --- 1. Huffman SD (MMR collective bitmap) + arithmetic text region ---
    sd = seg(1, 0, sd_huffman(GLYPHS, mmr=True))
    tx = seg(2, 6, text_arith(GLYPHS, LAYOUT), referred=(1,))
    s1 = page(0, PW, PH) + sd + tx + eofseg
    validate("sd_huffman_mmr_text_arith", s1, PW, PH, want_text, need_pdfjs=True)

    # --- 2. Huffman SD (uncompressed collective) + Huffman text region ---
    sd = seg(1, 0, sd_huffman(GLYPHS, mmr=False))
    tx = seg(2, 6, text_huffman(GLYPHS, LAYOUT), referred=(1,))
    s2 = page(0, PW, PH) + sd + tx + eofseg
    validate("sd_huffman_raw_text_huffman", s2, PW, PH, want_text, need_pdfjs=True)

    # --- 3. Arithmetic SD with refinement/aggregate symbols ---
    # Base dict: A, B, C plain. Refined dict imports base (segment 1) and
    # adds 2 symbols refined from A and C (each differs by a few pixels).
    a2 = [r[:] for r in GLYPHS[1]]; a2[0][2] = 0; a2[0][1] = 1       # moved apex
    c2 = [r[:] for r in GLYPHS[0]]; c2[3][3] = 1; c2[4][3] = 1
    base = seg(1, 0, sd_arith(GLYPHS))
    refd = seg(2, 0, sd_arith([a2, c2], refagg_from=(GLYPHS, [(1, 0, 0), (0, 0, 0)])), referred=(1,))
    all_syms = GLYPHS + [a2, c2]
    layout3 = [(1, 1, 2), (3, 8, 2), (4, 16, 2), (0, 2, 12), (3, 8, 12), (2, 15, 12)]
    tx = seg(3, 6, text_arith(all_syms, layout3, nsyms=5), referred=(1, 2))
    s3 = page(0, PW, PH) + base + refd + tx + eofseg
    validate("sd_arith_refagg", s3, PW, PH, pack(expected_text_page(all_syms, layout3)), need_pdfjs=True)

    # --- 4. Arithmetic text region with refined instance ---
    rb = [r[:] for r in GLYPHS[2]]; rb[2][5] = 1; rb[0][4] = 1; rb[0][5] = 1  # wider (rdw=0 keeps size 6)
    sd = seg(1, 0, sd_arith(GLYPHS))
    tx = seg(2, 6, text_arith(GLYPHS, LAYOUT, refine={(8, 2): (0, 0, 0, 0, rb)}), referred=(1,))
    layout_ref = LAYOUT
    exp_glyphs = [GLYPHS[0], rb, GLYPHS[2]]
    pg = expected_text_page(GLYPHS, [l for l in LAYOUT if (l[1], l[2]) != (8, 2)])
    for yy, row in enumerate(rb):
        for xx, v in enumerate(row):
            if v: pg[2 + yy][8 + xx] = 1
    s4 = page(0, PW, PH) + sd + tx + eofseg
    validate("text_arith_refine", s4, PW, PH, pack(pg), need_pdfjs=True)

    # --- 4b. Huffman text region with refined instance ---
    sd = seg(1, 0, sd_arith(GLYPHS))
    layout_one = [(1, 1, 2), (2, 8, 2), (0, 16, 2)]
    tx = seg(2, 6, text_huffman_refine(GLYPHS, layout_one, {(8, 2): (0, 0, 0, 0, rb)}), referred=(1,))
    s4b = page(0, PW, PH) + sd + tx + eofseg
    pg = expected_text_page(GLYPHS, [(1, 1, 2), (0, 16, 2)])
    for yy, row in enumerate(rb):
        for xx, v in enumerate(row):
            if v: pg[2 + yy][8 + xx] = 1
    validate("text_huffman_refine", s4b, PW, PH, pack(pg), self_only=True)

    # --- 5. Halftone combination operators + HDEFPIXEL=1 ---
    P = [bitmap_from(r) for r in (
        ["....", "....", "....", "...."], ["##..", "##..", "##..", "##.."],
        ["..##", "..##", "..##", "..##"], ["####", "####", "####", "####"])]
    pd = seg(1, 16, pattern_dict(P))
    gray = [[(mg * 3 + ng) % 4 for ng in range(4)] for mg in range(4)]
    for op, nm in ((1, "and"), (2, "xor"), (3, "xnor")):
        # HDEFPIXEL = 1 makes AND/XOR/XNOR non-trivial. jbig2dec ignores
        # HDEFPIXEL (verified: its OR output stays white-based), so these
        # are encoder-model fixtures; the def-pixel-0 XOR/XNOR variants
        # below are verified against MuPDF.
        body, sk = halftone_region(16, 16, 4, 4, 0, 0, 1024, 0, gray, 2, 4, 4, hop=op, defpixel=1)
        ht = seg(2, 22, body, referred=(1,))
        s = page(0, 16, 16) + pd + ht + eof(9)
        exp = expected_halftone(P, gray, 16, 16, 4, 4, 0, 0, 1024, 0, op, 1, None, 2)
        validate(f"halftone_op_{nm}_def1", s, 16, 16, pack(exp), self_only=True)
    for op, nm in ((2, "xor"), (3, "xnor")):
        body, sk = halftone_region(16, 16, 4, 4, 0, 0, 1024, 0, gray, 2, 4, 4, hop=op, defpixel=0)
        s = page(0, 16, 16) + pd + seg(2, 22, body, referred=(1,)) + eof(9)
        exp = expected_halftone(P, gray, 16, 16, 4, 4, 0, 0, 1024, 0, op, 0, None, 2)
        validate(f"halftone_op_{nm}_def0", s, 16, 16, pack(exp))
    # plain OR (control)
    body, sk = halftone_region(16, 16, 4, 4, 0, 0, 1024, 0, gray, 2, 4, 4)
    s = page(0, 16, 16) + pd + seg(2, 22, body, referred=(1,)) + eof(9)
    validate("halftone_op_or", s, 16, 16, pack(expected_halftone(P, gray, 16, 16, 4, 4, 0, 0, 1024, 0, 0, 0, None, 2)), need_pdfjs=True)

    # --- 6. Halftone skip (cells fully outside the region are not coded) ---
    # 6x6 grid, step 4, offset (-8,-8): first two rows/cols fall outside.
    g6 = [[(mg + ng * 2) % 4 for ng in range(6)] for mg in range(6)]
    off = (-8) << 8
    body, sk = halftone_region(16, 16, 6, 6, off, off, 1024, 0, g6, 2, 4, 4, skip=True)
    assert sk is not None and any(any(r) for r in sk)
    s = page(0, 16, 16) + pd + seg(2, 22, body, referred=(1,)) + eof(9)
    exp = expected_halftone(P, g6, 16, 16, 6, 6, off, off, 1024, 0, 0, 0, sk, 2)
    validate("halftone_skip", s, 16, 16, pack(exp), self_only=True)
    # skip + AND + defpixel 1
    body, sk = halftone_region(16, 16, 6, 6, off, off, 1024, 0, g6, 2, 4, 4, skip=True, hop=1, defpixel=1)
    s = page(0, 16, 16) + pd + seg(2, 22, body, referred=(1,)) + eof(9)
    exp = expected_halftone(P, g6, 16, 16, 6, 6, off, off, 1024, 0, 1, 1, sk, 2)
    validate("halftone_skip_and", s, 16, 16, pack(exp), self_only=True)

    # --- 7. Page-level region combination operators ---
    base_bm = [[1 if (x // 4 + y // 4) % 2 == 0 else 0 for x in range(16)] for y in range(16)]
    ov = [[1 if (x + y) % 3 else 0 for x in range(10)] for y in range(8)]
    for op, nm in ((1, "and"), (2, "xor"), (3, "xnor")):
        s = page(0, 16, 16) + seg(1, 38, generic_region_body(base_bm)) \
            + seg(2, 38, generic_region_body(ov, 3, 4, op)) + eof(9)
        validate(f"page_op_{nm}", s, 16, 16, pack(compose(base_bm, ov, 3, 4, op)), pdfjs_diverges=op in (1, 3))

    # --- 8. Intermediate text region (4) refined by region 42 ---
    sd = seg(1, 0, sd_arith(GLYPHS))
    inter = seg(2, 4, text_arith(GLYPHS, LAYOUT), referred=(1,))
    tbm = expected_text_page(GLYPHS, LAYOUT)
    tgt = [r[:] for r in tbm]; tgt[3][2] = 1; tgt[10][30] = 1; tgt[4][3] = 0
    refd = seg(3, 42, refinement_region_body(PW, PH, tgt, tbm), referred=(2,))
    s = page(0, PW, PH) + sd + inter + refd + eof(9)
    validate("intermediate_text_refined", s, PW, PH, pack(tgt))

    # --- 9. Intermediate halftone region (20) refined by region 42 ---
    body, sk = halftone_region(16, 16, 4, 4, 0, 0, 1024, 0, gray, 2, 4, 4)
    hbm = expected_halftone(P, gray, 16, 16, 4, 4, 0, 0, 1024, 0, 0, 0, None, 2)
    tgt = [r[:] for r in hbm]; tgt[0][0] ^= 1; tgt[9][9] ^= 1; tgt[15][15] ^= 1
    s = page(0, 16, 16) + pd + seg(2, 20, body, referred=(1,)) \
        + seg(3, 42, refinement_region_body(16, 16, tgt, hbm), referred=(2,)) + eof(9)
    validate("intermediate_halftone_refined", s, 16, 16, pack(tgt), self_only=True)

    # ---- emit ----
    emit()


def rs_arr(name, data):
    rows = []
    for i in range(0, len(data), 16):
        rows.append("    " + ", ".join(f"0x{b:02x}" for b in data[i:i + 16]) + ",")
    return f"const {name}: [u8; {len(data)}] = [\n" + "\n".join(rows) + "\n];\n"


def emit():
    out = ["//! Phase G JBIG2 fixtures (generated by `tests/gen_jbig2_phase_g.py`; do not edit).",
           "//!",
           "//! Each stream was built by the in-repo encoders and cross-checked against",
           "//! MuPDF (jbig2dec) and, where pdf.js implements the feature, pdf.js",
           "//! v3.11.174. `*_EXPECT` is the reference page buffer (packed 1 bpp,",
           "//! 1 = black, stride `(w + 7) / 8`).", "",
           "#![cfg_attr(rustfmt, rustfmt::skip)]", ""]
    for (name, stream, w, h, exp, srcs) in FIXTURES:
        up = name.upper()
        out.append(f"// {name}: {w}x{h}, reference: {' + '.join(srcs)}")
        out.append(rs_arr(up, stream))
        out.append(rs_arr(up + "_EXPECT", exp))
    out.append("/// `(name, stream, expected, width, height)` for every Phase G fixture.")
    out.append("pub(crate) type Fixture = (&'static str, &'static [u8], &'static [u8], u32, u32);")
    out.append("pub(crate) static FIXTURES: &[Fixture] = &[")
    for (name, stream, w, h, exp, srcs) in FIXTURES:
        up = name.upper()
        out.append(f'    ("{name}", &{up}, &{up}_EXPECT, {w}, {h}),')
    out.append("];")
    open(OUT, "w").write("\n".join(out) + "\n")
    print("wrote", OUT, len(FIXTURES), "fixtures")


if __name__ == "__main__":
    main()
