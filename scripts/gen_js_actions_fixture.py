#!/usr/bin/env python3
"""Generates tests/fixtures/js_actions.pdf and tests/fixtures/js_forms.pdf
(hand-written, no third-party source).

One page, one text field "calc" whose /AA /F (format) action runs JavaScript
exercising number<->string conversion (QuickJS -> snprintf/strtod), math
(libm), Date (gettimeofday/localtime_r) and heap churn (malloc/realloc/free).

js_forms.pdf is a small order form that exercises the Acrobat AForm library:
qty/price keystroke+format, total = qty*price (AFSimple_Calculate, /CO order),
grand = total * 1.1 through a function from /Names /JavaScript, a date, a
percent, a phone number and a 0..100 range-validated score.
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


# ---------------------------------------------------------------------------
# js_forms.pdf
# ---------------------------------------------------------------------------
def build_forms_pdf():
    # (name, value, key -> script)
    fields = [
        ("qty", "", {"K": 'AFNumber_Keystroke(0, 1, 0, 0, "", true);',
                     "F": 'AFNumber_Format(0, 1, 0, 0, "", true);'}),
        ("price", "", {"K": 'AFNumber_Keystroke(2, 0, 0, 0, "$", true);',
                       "F": 'AFNumber_Format(2, 0, 0, 0, "$", true);'}),
        ("total", "", {"C": 'AFSimple_Calculate("PRD", new Array("qty", "price"));',
                       "F": 'AFNumber_Format(2, 0, 0, 0, "$", true);'}),
        ("grand", "", {"C": 'event.value = addTax(getField("total").value);',
                       "F": 'AFNumber_Format(2, 0, 2, 0, "$", true);'}),
        ("date", "", {"K": 'AFDate_KeystrokeEx("dd/mm/yyyy");',
                      "F": 'AFDate_FormatEx("dd/mm/yyyy");'}),
        ("pct", "", {"K": 'AFPercent_Keystroke(1, 0);',
                     "F": 'AFPercent_Format(1, 0, false);'}),
        ("phone", "", {"K": 'AFSpecial_Keystroke(2);', "F": 'AFSpecial_Format(2);'}),
        ("score", "", {"V": 'AFRange_Validate(true, 0, true, 100);'}),
    ]
    n_fields = len(fields)
    first_field = 4
    first_action = first_field + n_fields
    objs = {}
    objs[1] = ("<< /Type /Catalog /Pages 2 0 R /Names << /JavaScript << /Names [(lib) %d 0 R] >> >> "
               "/AcroForm << /Fields [%s] /CO [%d 0 R %d 0 R] /DA (/Helv 0 Tf 0 g) >> >>")
    objs[2] = "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"
    objs[3] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Annots [%s] >>"
    next_action = first_action + 1  # first_action is the doc-level script
    refs = []
    for i, (name, val, aa) in enumerate(fields):
        oid = first_field + i
        refs.append(f"{oid} 0 R")
        aa_parts = []
        for key, js in aa.items():
            objs[next_action] = "<< /S /JavaScript /JS (" + esc(js) + ") >>"
            aa_parts.append(f"/{key} {next_action} 0 R")
            next_action += 1
        y = 260 - 30 * i
        objs[oid] = (f"<< /Type /Annot /Subtype /Widget /FT /Tx /T ({name}) /V ({val}) "
                     f"/Rect [10 {y} 190 {y + 22}] /F 4 /DA (/Helv 0 Tf 0 g) /P 3 0 R "
                     f"/AA << {' '.join(aa_parts)} >> >>")
    objs[first_action] = ("<< /S /JavaScript /JS (" +
                          esc("function addTax(v) { return Math.round(v * 1.1 * 100) / 100; }") + ") >>")
    objs[1] = objs[1] % (first_action, " ".join(refs), first_field + 2, first_field + 3)
    objs[3] = objs[3] % " ".join(refs)
    out = bytearray(b"%PDF-1.7\n")
    offs = {}
    for oid in sorted(objs):
        offs[oid] = len(out)
        out += f"{oid} 0 obj\n{objs[oid]}\nendobj\n".encode("latin-1")
    size = max(objs) + 1
    xref = len(out)
    out += f"xref\n0 {size}\n0000000000 65535 f \n".encode()
    for oid in range(1, size):
        out += f"{offs[oid]:010d} 00000 n \n".encode()
    out += f"trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    return out


forms = build_forms_pdf()
dest2 = dest.parent / "js_forms.pdf"
dest2.write_bytes(forms)
print(dest2, len(forms))
