#!/usr/bin/env python3
"""Generates tests/fixtures/js_actions.pdf (hand-written, no third-party source).

One page, one text field "calc" whose /AA /F (format) action runs JavaScript
exercising number<->string conversion (QuickJS -> snprintf/strtod), math
(libm), Date (gettimeofday/localtime_r) and heap churn (malloc/realloc/free).
"""
import pathlib

SCRIPT = r"""
var out = [];
out.push((0.1 + 0.2).toString());
out.push((1e21).toString());
out.push((123.456).toFixed(2));
out.push((1234.5678).toExponential(3));
out.push((0.000001234).toPrecision(3));
out.push((255).toString(16));
out.push(String(parseFloat("3.14159e2")));
out.push(String(Math.sqrt(2)));
out.push(String(Math.pow(2, 0.5) === Math.SQRT2));
out.push(Math.sin(Math.PI / 2).toFixed(6));
out.push(Math.atan2(1, 1).toFixed(6));
out.push(String(5e-324));
out.push(String(-0.5e-7));
var d = new Date(Date.UTC(2024, 1, 29, 12, 34, 56));
out.push(d.toISOString());
out.push(String(typeof new Date().getFullYear()));
var big = []; for (var i = 0; i < 20000; i++) big.push("s" + i);
out.push(String(big.join("").length));
out.push(JSON.stringify({a: [1, 2.5, "x"], b: null}));
event.value = out.join("|");
app.alert("done:" + out.length);
"""

def esc(s: str) -> str:
    return s.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")

objs = [
    "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) >> >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Annots [4 0 R] >>",
    "<< /Type /Annot /Subtype /Widget /FT /Tx /T (calc) /V () /Rect [10 10 190 40] /F 4 "
    "/DA (/Helv 0 Tf 0 g) /P 3 0 R /AA << /F 5 0 R >> >>",
    "<< /S /JavaScript /JS (" + esc(SCRIPT.strip()) + ") >>",
]
out = bytearray(b"%PDF-1.7\n")
offs = []
for i, body in enumerate(objs, 1):
    offs.append(len(out))
    out += f"{i} 0 obj\n{body}\nendobj\n".encode("latin-1")
xref = len(out)
out += f"xref\n0 {len(objs)+1}\n0000000000 65535 f \n".encode()
for o in offs:
    out += f"{o:010d} 00000 n \n".encode()
out += f"trailer\n<< /Size {len(objs)+1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
dest = pathlib.Path(__file__).resolve().parent.parent / "tests" / "fixtures" / "js_actions.pdf"
dest.write_bytes(out)
print(dest, len(out))
