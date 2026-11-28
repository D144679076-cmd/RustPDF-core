// Acrobat AForm number / percent / special / calculate / range functions.
function AFMakeNumber(v) {
    if (typeof v === "number") return isFinite(v) ? v : null;
    if (v === null || v === undefined) return null;
    var s = String(v).replace(/^\s+|\s+$/g, "");
    if (s === "") return null;
    var c = s.lastIndexOf(","), p = s.lastIndexOf(".");
    if (c >= 0 && p >= 0) {
        s = c > p ? s.replace(/\./g, "").replace(",", ".") : s.replace(/,/g, "");
    } else if (c >= 0) {
        s = s.split(",").length === 2 ? s.replace(",", ".") : s.replace(/,/g, "");
    }
    return __pdf_numeric(s);
}

function AFMergeChange(ev) {
    ev = ev || event;
    var v = ev.value === undefined || ev.value === null ? "" : String(ev.value);
    if (ev.willCommit) return v;
    var ch = ev.change === undefined || ev.change === null ? "" : String(ev.change);
    var a = Math.max(0, Math.min(ev.selStart || 0, v.length));
    var b = Math.max(a, Math.min(ev.selEnd || 0, v.length));
    return v.substring(0, a) + ch + v.substring(b);
}

function AFExactMatch(patterns, str) {
    if (!(patterns instanceof Array)) patterns = [patterns];
    str = String(str);
    for (var i = 0; i < patterns.length; i++) {
        var m = patterns[i].exec(str);
        if (m && m[0].length === str.length) return i + 1;
    }
    return 0;
}

function __pdf_reject(msg) {
    event.rc = false;
    if (event.willCommit) app.alert(msg);
}

function __pdf_clean(n) { return parseFloat(n.toPrecision(15)); }

function __pdf_fmt_number(n, nDec, sepStyle, negStyle, cur, prepend) {
    nDec = Math.max(0, Math.min(20, Math.floor(Number(nDec) || 0)));
    var neg = n < 0, body = __pdf_fixed(Math.abs(n), nDec);
    if (neg && Number(body) === 0) neg = false;
    body = __pdf_group(body, Number(sepStyle) || 0);
    cur = cur === undefined || cur === null ? "" : String(cur);
    var s = prepend ? cur + body : body + cur;
    negStyle = Number(negStyle) || 0;
    if (neg) s = (negStyle >= 2) ? "(" + s + ")" : "-" + s;
    if (neg && (negStyle === 1 || negStyle === 3) && event.target) event.target.textColor = color.red;
    else if (event.target && event.target.textColor === color.red) event.target.textColor = color.black;
    return s;
}

function AFNumber_Format(nDec, sepStyle, negStyle, currStyle, strCurrency, bCurrencyPrepend) {
    if (event.value === "" || event.value === null || event.value === undefined) return;
    var n = AFMakeNumber(event.value);
    if (n === null) { event.value = ""; return; }
    event.value = __pdf_fmt_number(n, nDec, sepStyle, negStyle, strCurrency, bCurrencyPrepend);
}

function __pdf_num_keystroke(msg) {
    var s = AFMergeChange(event);
    if (event.willCommit) {
        if (s === "") return;
        if (AFMakeNumber(s) === null) __pdf_reject(msg);
    } else if (!/^[+-]?[0-9]*[.,]?[0-9]*$/.test(s)) {
        event.rc = false;
    }
}

function AFNumber_Keystroke(nDec, sepStyle, negStyle, currStyle, strCurrency, bCurrencyPrepend) {
    __pdf_num_keystroke("Invalid number: please enter a numeric value.");
}

function AFPercent_Format(nDec, sepStyle, bPercentPrepend) {
    if (event.value === "" || event.value === null || event.value === undefined) return;
    var n = AFMakeNumber(event.value);
    if (n === null) { event.value = ""; return; }
    event.value = __pdf_fmt_number(__pdf_clean(n * 100), nDec, sepStyle, 0, "%", !!bPercentPrepend);
}

function AFPercent_Keystroke(nDec, sepStyle) {
    __pdf_num_keystroke("Invalid percentage: please enter a numeric value.");
}

var __pdf_special = [["99999"], ["99999-9999"], ["(999) 999-9999", "999-9999"], ["999-99-9999"]];

// Does `str` conform to `mask`? Literal mask characters the user omitted are tolerated.
function __pdf_mask_match(mask, str, partial) {
    var si = 0;
    for (var mi = 0; mi < mask.length; mi++) {
        var mc = mask.charAt(mi);
        if (mc === "\\") { mi++; if (si < str.length && str.charAt(si) === mask.charAt(mi)) si++; continue; }
        if (mc === ">" || mc === "<" || mc === "=") continue;
        if (mc === "*") return true;
        var isClass = "9AX?".indexOf(mc) >= 0;
        if (si >= str.length) {
            if (partial) return true;
            if (isClass) return false;
            continue;
        }
        var c = str.charAt(si);
        if (!isClass) { if (c === mc) si++; continue; }
        var ok = mc === "9" ? /[0-9]/.test(c) : mc === "A" ? /[A-Za-z]/.test(c) : mc === "X" ? /[A-Za-z0-9]/.test(c) : true;
        if (!ok) return false;
        si++;
    }
    return si >= str.length;
}

function AFSpecial_Format(psf) {
    if (event.value === "" || event.value === null || event.value === undefined) return;
    var masks = __pdf_special[Number(psf)];
    if (!masks) throw new RangeError("AFSpecial_Format: invalid format index");
    var v = String(event.value), mask = masks[0];
    if (Number(psf) === 2) {
        var digits = v.replace(/[^0-9]/g, "").length;
        if (digits <= 7) mask = masks[1];
    }
    event.value = util.printx(mask, v);
}

function AFSpecial_KeystrokeEx(mask) {
    var s = AFMergeChange(event);
    if (s === "") return;
    var masks = mask instanceof Array ? mask : [String(mask)];
    for (var i = 0; i < masks.length; i++) {
        if (__pdf_mask_match(masks[i], s, !event.willCommit)) return;
    }
    __pdf_reject("Invalid value: it must match the format " + masks.join(" or ") + ".");
}

function AFSpecial_Keystroke(psf) {
    var masks = __pdf_special[Number(psf)];
    if (!masks) throw new RangeError("AFSpecial_Keystroke: invalid format index");
    AFSpecial_KeystrokeEx(masks);
}

function __pdf_calc_names(fields) {
    var names = fields instanceof Array ? fields
        : String(fields).split(",").map(function (s) { return s.replace(/^\s+|\s+$/g, ""); });
    var out = [];
    names.forEach(function (n) {
        n = String(n);
        var full = __pdf_lookup(n);
        if (full !== null) { out.push(full); return; }
        for (var i = 0; i < __pdf_order.length; i++) {
            if (__pdf_order[i].indexOf(n + ".") === 0) out.push(__pdf_order[i]);
        }
    });
    return out;
}

function AFSimple_Calculate(cFunction, cFields) {
    var fn = String(cFunction).toUpperCase();
    if (["SUM", "AVG", "PRD", "MIN", "MAX"].indexOf(fn) < 0)
        throw new RangeError("AFSimple_Calculate: unknown function " + cFunction);
    var vals = [];
    __pdf_calc_names(cFields).forEach(function (n) {
        var x = AFMakeNumber(__pdf_vals[n]);
        if (x !== null) vals.push(x);
    });
    var r = 0;
    if (vals.length) {
        if (fn === "SUM" || fn === "AVG") {
            r = vals.reduce(function (a, b) { return a + b; }, 0);
            if (fn === "AVG") r /= vals.length;
        } else if (fn === "PRD") r = vals.reduce(function (a, b) { return a * b; }, 1);
        else if (fn === "MIN") r = Math.min.apply(null, vals);
        else r = Math.max.apply(null, vals);
    }
    event.value = __pdf_clean(r);
}

function AFRange_Validate(bGreaterThan, nGreaterThan, bLessThan, nLessThan) {
    if (event.value === "" || event.value === null || event.value === undefined) return;
    var n = AFMakeNumber(event.value), bad = n === null;
    var msg = "Invalid value: must be a number";
    if (!bad) {
        if (bGreaterThan && bLessThan) {
            msg = "Invalid value: must be greater than or equal to " + nGreaterThan + " and less than or equal to " + nLessThan + ".";
            bad = n < nGreaterThan || n > nLessThan;
        } else if (bGreaterThan) {
            msg = "Invalid value: must be greater than or equal to " + nGreaterThan + ".";
            bad = n < nGreaterThan;
        } else if (bLessThan) {
            msg = "Invalid value: must be less than or equal to " + nLessThan + ".";
            bad = n > nLessThan;
        }
    }
    if (bad) { event.rc = false; app.alert(msg); }
}
