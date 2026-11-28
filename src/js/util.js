// util.printf / printd / printx / scand (own implementation of the Acrobat util object).
var __pdf_months = ["January","February","March","April","May","June","July","August","September","October","November","December"];
var __pdf_days = ["Sunday","Monday","Tuesday","Wednesday","Thursday","Friday","Saturday"];

function __pdf_pad(n, w) { var s = String(n); while (s.length < w) s = "0" + s; return s; }

// Group the integer digits of an unsigned decimal string. style 0..4.
function __pdf_group(digitsStr, style) {
    var seps = [[",", "."], ["", "."], [".", ","], ["", ","], ["'", "."]];
    var sp = seps[style] || seps[0];
    var parts = digitsStr.split(".");
    var ip = parts[0], out = "";
    if (sp[0] !== "") {
        while (ip.length > 3) { out = sp[0] + ip.slice(-3) + out; ip = ip.slice(0, -3); }
    }
    out = ip + out;
    return parts.length > 1 ? out + sp[1] + parts[1] : out;
}

// Unsigned fixed-point string of |n| with nDec decimals.
function __pdf_fixed(abs, nDec) {
    if (abs >= 1e21) return String(abs);
    return abs.toFixed(nDec);
}

var __pdf_dtok = /\\.|yyyy|yy|mmmm|mmm|mm|m|dddd|ddd|dd|d|HH|H|hh|h|MM|M|ss|s|tt|t/g;
var __pdf_legacy = ["D:yyyymmddHHMMss", "yyyy.mm.dd HH:MM:ss", "m/d/yy h:MM:ss tt"];

var util = {
    printd: function (fmt, d) {
        if (typeof fmt === "number") fmt = __pdf_legacy[fmt] || __pdf_legacy[0];
        fmt = String(fmt);
        if (!(d instanceof Date) || isNaN(d.getTime())) throw new TypeError("util.printd: invalid date");
        var h12 = d.getHours() % 12 || 12;
        return fmt.replace(__pdf_dtok, function (t) {
            switch (t) {
                case "yyyy": return __pdf_pad(d.getFullYear(), 4);
                case "yy": return __pdf_pad(d.getFullYear() % 100, 2);
                case "mmmm": return __pdf_months[d.getMonth()];
                case "mmm": return __pdf_months[d.getMonth()].slice(0, 3);
                case "mm": return __pdf_pad(d.getMonth() + 1, 2);
                case "m": return String(d.getMonth() + 1);
                case "dddd": return __pdf_days[d.getDay()];
                case "ddd": return __pdf_days[d.getDay()].slice(0, 3);
                case "dd": return __pdf_pad(d.getDate(), 2);
                case "d": return String(d.getDate());
                case "HH": return __pdf_pad(d.getHours(), 2);
                case "H": return String(d.getHours());
                case "hh": return __pdf_pad(h12, 2);
                case "h": return String(h12);
                case "MM": return __pdf_pad(d.getMinutes(), 2);
                case "M": return String(d.getMinutes());
                case "ss": return __pdf_pad(d.getSeconds(), 2);
                case "s": return String(d.getSeconds());
                case "tt": return d.getHours() < 12 ? "am" : "pm";
                case "t": return d.getHours() < 12 ? "a" : "p";
                default: return t.charAt(1); // escaped literal
            }
        });
    },

    scand: function (fmt, str) {
        if (typeof fmt === "number") fmt = __pdf_legacy[fmt] || __pdf_legacy[0];
        fmt = String(fmt); str = String(str);
        var kinds = [], re = "^\\s*", last = 0, m;
        __pdf_dtok.lastIndex = 0;
        function lit(s) { return s.replace(/[.*+?^${}()|[\]\\\/]/g, "\\$&").replace(/\s+/g, "\\s*"); }
        while ((m = __pdf_dtok.exec(fmt)) !== null) {
            re += lit(fmt.slice(last, m.index));
            last = m.index + m[0].length;
            var t = m[0];
            if (t.charAt(0) === "\\") { re += lit(t.charAt(1)); continue; }
            kinds.push(t);
            if (t === "yyyy") re += "(\\d{4})";
            else if (t === "mmmm" || t === "dddd" || t === "ddd") re += "([A-Za-z]+)";
            else if (t === "mmm") re += "([A-Za-z]{3})";
            else if (t === "tt") re += "([AaPp][Mm])";
            else if (t === "t") re += "([AaPp])";
            else if (t === "yy") re += "(\\d{2})";
            else re += "(\\d{1,2})";
        }
        re += lit(fmt.slice(last)) + "\\s*$";
        var mt = new RegExp(re).exec(str);
        if (!mt) return null;
        var now = new Date();
        var y = now.getFullYear(), mo = 0, da = 1, H = 0, Mi = 0, S = 0, pm = null, h12 = false;
        var hasDate = false, hasYear = false;
        for (var i = 0; i < kinds.length; i++) {
            var k = kinds[i], v = mt[i + 1];
            if (k === "yyyy") { y = parseInt(v, 10); hasYear = true; hasDate = true; }
            else if (k === "yy") { var yy = parseInt(v, 10); y = yy < 50 ? 2000 + yy : 1900 + yy; hasYear = true; hasDate = true; }
            else if (k === "mm" || k === "m") { mo = parseInt(v, 10) - 1; hasDate = true; }
            else if (k === "mmmm" || k === "mmm") {
                var idx = -1, lv = v.toLowerCase();
                for (var j = 0; j < 12; j++) {
                    var nm = __pdf_months[j].toLowerCase();
                    if (k === "mmmm" ? nm === lv : nm.slice(0, 3) === lv) idx = j;
                }
                if (idx < 0) return null;
                mo = idx; hasDate = true;
            }
            else if (k === "dd" || k === "d") { da = parseInt(v, 10); hasDate = true; }
            else if (k === "HH" || k === "H") H = parseInt(v, 10);
            else if (k === "hh" || k === "h") { H = parseInt(v, 10); h12 = true; }
            else if (k === "MM" || k === "M") Mi = parseInt(v, 10);
            else if (k === "ss" || k === "s") S = parseInt(v, 10);
            else if (k === "tt" || k === "t") pm = v.charAt(0).toLowerCase() === "p";
        }
        if (h12) { if (H < 1 || H > 12) return null; H = H % 12; if (pm) H += 12; }
        else if (pm !== null && H < 12 && pm) H += 12;
        if (H > 23 || Mi > 59 || S > 59 || mo < 0 || mo > 11 || da < 1 || da > 31) return null;
        if (!hasDate) { mo = now.getMonth(); da = now.getDate(); }
        var d = new Date(2000, 0, 1, 12, 0, 0);
        d.setFullYear(y, mo, da);
        if (d.getFullYear() !== y || d.getMonth() !== mo || d.getDate() !== da) return null;
        d.setHours(H, Mi, S, 0);
        return d;
    },

    printf: function (fmt) {
        var args = Array.prototype.slice.call(arguments, 1), ai = 0;
        var re = /%(%|(?:,([0-4]))?([-+ 0#]*)(\d*)(?:\.(\d+))?([dfsxX]))/g;
        return String(fmt).replace(re, function (m, pct, sep, flags, width, prec, conv) {
            if (pct === "%") return "%";
            if (ai >= args.length) throw new TypeError("util.printf: missing argument for " + m);
            var a = args[ai++], body, neg = false;
            if (conv === "s") {
                body = String(a);
                if (prec !== undefined) body = body.slice(0, parseInt(prec, 10));
            } else {
                var n = Number(a);
                if (isNaN(n)) { body = "NaN"; }
                else {
                    if (conv === "x" || conv === "X") {
                        n = Math.trunc(n); if (n < 0) n = n >>> 0;
                        body = n.toString(16);
                        if (conv === "X") body = body.toUpperCase();
                        if (flags.indexOf("#") >= 0 && n !== 0) body = (conv === "X" ? "0X" : "0x") + body;
                    } else {
                        neg = n < 0 && (conv === "f" ? Number(Math.abs(n).toFixed(prec === undefined ? 6 : parseInt(prec, 10))) !== 0 : Math.trunc(n) !== 0);
                        var abs = Math.abs(n);
                        body = conv === "d" ? __pdf_fixed(Math.trunc(abs), 0)
                             : __pdf_fixed(abs, prec === undefined ? 6 : parseInt(prec, 10));
                        if (sep !== undefined) body = __pdf_group(body, parseInt(sep, 10));
                        else if (conv === "f") { /* plain decimal point */ }
                    }
                    if (neg) body = "-" + body;
                    else if (flags.indexOf("+") >= 0) body = "+" + body;
                    else if (flags.indexOf(" ") >= 0) body = " " + body;
                }
            }
            var w = width === "" ? 0 : parseInt(width, 10);
            if (body.length < w) {
                var padn = w - body.length;
                if (flags.indexOf("-") >= 0) body += new Array(padn + 1).join(" ");
                else if (flags.indexOf("0") >= 0 && conv !== "s") {
                    var sg = /^[-+ ]/.test(body) ? body.charAt(0) : "";
                    body = sg + new Array(padn + 1).join("0") + body.slice(sg.length);
                } else body = new Array(padn + 1).join(" ") + body;
            }
            return body;
        });
    },

    printx: function (mask, str) {
        mask = String(mask); str = String(str);
        var out = "", si = 0, mode = "=", keep = 0;
        function conv(c) { return mode === ">" ? c.toUpperCase() : mode === "<" ? c.toLowerCase() : c; }
        function take(test) {
            while (si < str.length) { var c = str.charAt(si++); if (test(c)) return c; }
            return null;
        }
        for (var mi = 0; mi < mask.length; mi++) {
            var mc = mask.charAt(mi), c;
            if (mc === "\\") { mi++; if (mi < mask.length) out += mask.charAt(mi); continue; }
            if (mc === ">" || mc === "<" || mc === "=") { mode = mc; continue; }
            if (mc === "9") c = take(function (x) { return x >= "0" && x <= "9"; });
            else if (mc === "A") c = take(function (x) { return /[A-Za-z]/.test(x); });
            else if (mc === "X") c = take(function (x) { return /[A-Za-z0-9]/.test(x); });
            else if (mc === "?") c = take(function () { return true; });
            else if (mc === "*") { out += conv(str.slice(si)); si = str.length; keep = out.length; break; }
            else { out += mc; continue; }
            if (c === null) { out = out.slice(0, keep); break; }
            out += conv(c);
            keep = out.length;
        }
        return out;
    }
};
