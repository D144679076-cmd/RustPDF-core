// Acrobat AForm date / time functions.
var __pdf_datefmts = ["m/d", "m/d/yy", "mm/dd/yy", "mm/yy", "d-mmm", "d-mmm-yy", "dd-mmm-yy", "yy-mm-dd", "mmm-yy", "mmmm-yy", "mmm d, yyyy", "mmmm d, yyyy", "m/d/yy h:MM tt", "m/d/yy HH:MM"];
var __pdf_timefmts = ["HH:MM", "h:MM tt", "HH:MM:ss", "h:MM:ss tt"];
var __pdf_datefallback = ["m/d/yyyy", "m/d/yy", "yyyy/m/d", "d-mmm-yyyy", "d-mmm-yy", "mmm d, yyyy", "mmmm d, yyyy", "d mmmm yyyy", "d mmm yyyy", "mmm yyyy", "mmmm yyyy", "m/d/yyyy h:MM tt", "m/d/yyyy HH:MM"];
var __pdf_timefallback = ["HH:MM:ss", "HH:MM", "h:MM:ss tt", "h:MM tt", "h tt", "HH"];

function AFParseDateEx(str, fmt) {
    str = String(str);
    var d = fmt ? util.scand(fmt, str) : null;
    if (d) return d;
    var m = /^\s*(\d{4})-(\d{1,2})-(\d{1,2})(?:[T ](\d{1,2}):(\d{2})(?::(\d{2}))?)?\s*$/.exec(str);
    if (m) return util.scand("yyyy-m-d" + (m[4] ? " H:M" + (m[6] ? ":s" : "") : ""),
        m[1] + "-" + m[2] + "-" + m[3] + (m[4] ? " " + m[4] + ":" + m[5] + (m[6] ? ":" + m[6] : "") : ""));
    for (var i = 0; i < __pdf_datefallback.length; i++) {
        d = util.scand(__pdf_datefallback[i], str);
        if (d) return d;
    }
    return null;
}

function __pdf_parse_time(str, fmt) {
    var d = fmt ? util.scand(fmt, String(str)) : null;
    if (d) return d;
    for (var i = 0; i < __pdf_timefallback.length; i++) {
        d = util.scand(__pdf_timefallback[i], String(str));
        if (d) return d;
    }
    return null;
}

function __pdf_empty(v) { return v === "" || v === null || v === undefined; }

function __pdf_dt_format(fmt, parser) {
    if (__pdf_empty(event.value)) return;
    var d = parser(event.value, fmt);
    event.value = d ? util.printd(fmt, d) : "";
}

function __pdf_dt_keystroke(fmt, parser, what) {
    if (!event.willCommit) return;
    var v = event.value;
    if (__pdf_empty(v)) return;
    if (!parser(v, fmt)) {
        event.rc = false;
        app.alert("Invalid " + what + ": please make sure it exists and matches the format " + fmt + ".");
    }
}

function AFDate_FormatEx(cFormat) { __pdf_dt_format(String(cFormat), AFParseDateEx); }
function AFDate_KeystrokeEx(cFormat) { __pdf_dt_keystroke(String(cFormat), AFParseDateEx, "date"); }
function AFDate_Format(idx) {
    var f = __pdf_datefmts[Number(idx)];
    if (!f) throw new RangeError("AFDate_Format: invalid format index");
    AFDate_FormatEx(f);
}
function AFDate_Keystroke(idx) {
    var f = __pdf_datefmts[Number(idx)];
    if (!f) throw new RangeError("AFDate_Keystroke: invalid format index");
    AFDate_KeystrokeEx(f);
}

function AFTime_FormatEx(cFormat) { __pdf_dt_format(String(cFormat), __pdf_parse_time); }
function AFTime_KeystrokeEx(cFormat) { __pdf_dt_keystroke(String(cFormat), __pdf_parse_time, "time"); }
function AFTime_Format(idx) {
    var f = __pdf_timefmts[Number(idx)];
    if (!f) throw new RangeError("AFTime_Format: invalid format index");
    AFTime_FormatEx(f);
}
function AFTime_Keystroke(idx) {
    var f = __pdf_timefmts[Number(idx)];
    if (!f) throw new RangeError("AFTime_Keystroke: invalid format index");
    AFTime_KeystrokeEx(f);
}
