#!/usr/bin/env python3
"""QM-coder (MQ) arithmetic ENCODER for JBIG2 fixture generation.

Port of OpenJPEG's encoder (`mqc.c` / `mqc_inl.h`, 2-clause BSD, UCL):
  - `opj_mqc_init_enc`  -> INITENC (A=0x8000, C=0, CT=12, fake byte 0)
  - `opj_mqc_codemps_macro` / `opj_mqc_codelps_macro` -> ENCODE
  - `opj_mqc_renorme_macro` -> renormalization while encoding
  - `opj_mqc_byteout`   -> byte output with 0xFF bit stuffing
  - `opj_mqc_setbits` + `opj_mqc_flush` -> FLUSH (trailing 0xFF dropped,
    matching `opj_mqc_numbytes` semantics)

The QE state table is Table C.2, identical to the 47 entries used by the
Rust decoder (`src/parser/jbig2/arith.rs`) and by pdf.js.

`MQDecoder` below is a line-by-line Python mirror of the Rust decoder
(`ArithmeticDecoder` in arith.rs) and exists ONLY so `selftest()` can prove
encoder/decoder round-trip before any fixture depends on this encoder.

Run directly for a self-test:  python3 tests/jbig2_mq.py
"""
import random
import sys

# Table C.2: (qe, nmps, nlps, switch_flag) — mirrors QE_TABLE in arith.rs.
QE = [
    (0x5601, 1, 1, 1), (0x3401, 2, 6, 0), (0x1801, 3, 9, 0),
    (0x0ac1, 4, 12, 0), (0x0521, 5, 29, 0), (0x0221, 38, 33, 0),
    (0x5601, 7, 6, 1), (0x5401, 8, 14, 0), (0x4801, 9, 14, 0),
    (0x3801, 10, 14, 0), (0x3001, 11, 17, 0), (0x2401, 12, 18, 0),
    (0x1c01, 13, 20, 0), (0x1601, 29, 21, 0), (0x5601, 15, 14, 1),
    (0x5401, 16, 14, 0), (0x5101, 17, 15, 0), (0x4801, 18, 16, 0),
    (0x3801, 19, 17, 0), (0x3401, 20, 18, 0), (0x3001, 21, 19, 0),
    (0x2801, 22, 19, 0), (0x2401, 23, 20, 0), (0x2201, 24, 21, 0),
    (0x1c01, 25, 22, 0), (0x1801, 26, 23, 0), (0x1601, 27, 24, 0),
    (0x1401, 28, 25, 0), (0x1201, 29, 26, 0), (0x1101, 30, 27, 0),
    (0x0ac1, 31, 28, 0), (0x09c1, 32, 29, 0), (0x08a1, 33, 30, 0),
    (0x0521, 34, 31, 0), (0x0441, 35, 32, 0), (0x02a1, 36, 33, 0),
    (0x0221, 37, 34, 0), (0x0141, 38, 35, 0), (0x0111, 39, 36, 0),
    (0x0085, 40, 37, 0), (0x0049, 41, 38, 0), (0x0025, 42, 39, 0),
    (0x0015, 43, 40, 0), (0x0009, 44, 41, 0), (0x0005, 45, 42, 0),
    (0x0001, 45, 43, 0), (0x5601, 46, 46, 0),
]


class MQEncoder:
    """MQ-coder encoder over a growing byte buffer (OpenJPEG `mqc.c`).

    Contexts are `(index, mps)` pairs, indexed by an arbitrary context id
    chosen by the caller (JBIG2 uses its own adaptive-context numbering).
    """

    def __init__(self, nctx=65536):
        self.a = 0x8000
        self.c = 0
        self.ct = 12
        # buf[0] is the "fake byte" that OpenJPEG keeps at `start - 1`
        # (initialised to 0); real output starts at buf[1].
        self.buf = bytearray([0])
        self.bp = 0
        self.ctx = [[0, 0] for _ in range(nctx)]

    def set_state(self, ci, index, mps):
        """Force a context to a given Table C.2 index / MPS (rarely needed)."""
        self.ctx[ci] = [index, mps]

    def _byteout(self):
        # opj_mqc_byteout (mqc.c:487) — carry propagation + 0xFF stuffing.
        if self.buf[self.bp] == 0xFF:
            self.bp += 1
            while len(self.buf) <= self.bp:
                self.buf.append(0)
            self.buf[self.bp] = (self.c >> 20) & 0xFF
            self.c &= 0xFFFFF
            self.ct = 7
        elif (self.c & 0x8000000) == 0:
            self.bp += 1
            while len(self.buf) <= self.bp:
                self.buf.append(0)
            self.buf[self.bp] = (self.c >> 19) & 0xFF
            self.c &= 0x7FFFF
            self.ct = 8
        else:
            self.buf[self.bp] = (self.buf[self.bp] + 1) & 0xFF
            if self.buf[self.bp] == 0xFF:
                self.c &= 0x7FFFFFF
                self.bp += 1
                while len(self.buf) <= self.bp:
                    self.buf.append(0)
                self.buf[self.bp] = (self.c >> 20) & 0xFF
                self.c &= 0xFFFFF
                self.ct = 7
            else:
                self.bp += 1
                while len(self.buf) <= self.bp:
                    self.buf.append(0)
                self.buf[self.bp] = (self.c >> 19) & 0xFF
                self.c &= 0x7FFFF
                self.ct = 8

    def _renorme(self):
        # opj_mqc_renorme_macro (mqc_inl.h:210)
        while (self.a & 0x8000) == 0:
            self.a <<= 1
            self.c <<= 1
            self.ct -= 1
            if self.ct == 0:
                self._byteout()

    def encode(self, d, ci):
        """Encode one decision `d` (0/1) in context `ci`."""
        st = self.ctx[ci]
        qe, nmps, nlps, sw = QE[st[0]]
        if st[1] == d:
            # codemps
            self.a -= qe
            if (self.a & 0x8000) == 0:
                if self.a < qe:
                    self.a = qe
                else:
                    self.c += qe
                st[0] = nmps
                self._renorme()
            else:
                self.c += qe
        else:
            # codelps
            self.a -= qe
            if self.a < qe:
                self.c += qe
            else:
                self.a = qe
            if sw:
                st[1] ^= 1
            st[0] = nlps
            self._renorme()

    def flush(self):
        """C.2.9 FLUSH; returns the coded bytes (trailing 0xFF dropped)."""
        # setbits
        tempc = self.c + self.a
        self.c |= 0xFFFF
        if self.c >= tempc:
            self.c -= 0x8000
        self.c <<= self.ct
        self._byteout()
        self.c <<= self.ct
        self._byteout()
        if self.buf[self.bp] != 0xFF:
            return bytes(self.buf[1:self.bp + 1])
        return bytes(self.buf[1:self.bp])


class MQDecoder:
    """Line-by-line Python mirror of `ArithmeticDecoder` (arith.rs).

    Exists for round-trip validation only; the Rust decoder is the oracle
    used by the fixtures.
    """

    def __init__(self, data, start, end):
        self.data = data
        self.bp = start
        self.data_end = end
        self.chigh = data[start] if start < len(data) else 0
        self.clow = 0
        self.ct = 0
        self.a = 0
        self.byte_in()
        self.chigh = ((self.chigh << 7) & 0xFFFF) | ((self.clow >> 9) & 0x7F)
        self.clow = (self.clow << 7) & 0xFFFF
        self.ct -= 7
        self.a = 0x8000

    def _get(self, i):
        return self.data[i] if 0 <= i < len(self.data) else 0

    def byte_in(self):
        d, bp = self.data, self.bp
        if self._get(bp) == 0xFF:
            if self._get(bp + 1) > 0x8F:
                self.clow += 0xFF00
                self.ct = 8
            else:
                bp += 1
                self.clow += self._get(bp) << 9
                self.ct = 7
                self.bp = bp
        else:
            bp += 1
            if bp < self.data_end:
                self.clow += self._get(bp) << 8
            else:
                self.clow += 0xFF00
            self.ct = 8
            self.bp = bp
        if self.clow > 0xFFFF:
            self.chigh += self.clow >> 16
            self.clow &= 0xFFFF

    def read_bit(self, contexts, pos):
        cx_index = contexts[pos] >> 1
        cx_mps = contexts[pos] & 1
        qe, nmps, nlps, sw = QE[cx_index]
        a_orig = self.a - qe
        a = a_orig
        if self.chigh < qe:
            a = qe
            if a_orig < qe:
                d = cx_mps
                cx_index = nmps
            else:
                d = 1 ^ cx_mps
                if sw:
                    cx_mps = d
                cx_index = nlps
        else:
            self.chigh -= qe
            if (a & 0x8000) != 0:
                self.a = a
                return cx_mps
            if a < qe:
                d = 1 ^ cx_mps
                if sw:
                    cx_mps = d
                cx_index = nlps
            else:
                d = cx_mps
                cx_index = nmps
        while True:
            if self.ct == 0:
                self.byte_in()
            a <<= 1
            self.chigh = ((self.chigh << 1) & 0xFFFF) | ((self.clow >> 15) & 1)
            self.clow = (self.clow << 1) & 0xFFFF
            self.ct -= 1
            if (a & 0x8000) != 0:
                break
        self.a = a
        contexts[pos] = (cx_index << 1) | cx_mps
        return d


def selftest():
    """Round-trip random decisions through encoder -> decoder.

    Fails loudly (non-zero exit) if encoder and decoder disagree, which
    would mean this encoder cannot be trusted to build fixtures.
    """
    rng = random.Random(0xC0FFEE)
    for trial in range(200):
        nctx = rng.randint(1, 64)
        nbits = rng.randint(1, 3000)
        # Skewed sources so both MPS and LPS paths (and switch_flag) are hit.
        bias = rng.choice([0.5, 0.9, 0.99, 0.01])
        bits = [1 if rng.random() < bias else 0 for _ in range(nbits)]
        order = [rng.randrange(nctx) for _ in range(nbits)]

        enc = MQEncoder(nctx=nctx)
        for b, ci in zip(bits, order):
            enc.encode(b, ci)
        blob = enc.flush()

        dec = MQDecoder(blob, 0, len(blob))
        contexts = [0] * nctx
        out = [dec.read_bit(contexts, ci) for ci in order]
        if out != bits:
            bad = next(i for i in range(nbits) if out[i] != bits[i])
            sys.stderr.write(
                f"round-trip FAILED trial={trial} at bit {bad}/{nbits}: "
                f"want {bits[bad]} got {out[bad]} (ctx {order[bad]})\n"
            )
            return 1
    # Empty blob must still initialise (BMSIZE == 0 refinement windows).
    MQDecoder(b"", 0, 0)
    print(f"MQ encoder selftest OK (200 trials)")
    return 0


if __name__ == "__main__":
    sys.exit(selftest())
