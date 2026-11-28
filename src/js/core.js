// Recto PDF JavaScript runtime: core objects (app, color, doc, fields, event).
// Evaluated after `var __pdf_init = {...}` is defined by the Rust host.
var __pdf_alerts = [];
var __pdf_fields = [];
var __pdf_vals = {};
var __pdf_infos = {};
var __pdf_order = [];
var __pdf_objs = {};

var console = {
    log: function () {}, warn: function () {}, error: function () {},
    println: function () {}
};

var app = {
    viewerType: "Reader", viewerVariation: "Reader", viewerVersion: 11,
    language: "ENU", platform: "WIN",
    alert: function (msg) { __pdf_alerts.push(String(msg)); return 1; },
    beep: function () {},
    setTimeOut: function () { return null; },
    setInterval: function () { return null; },
    clearTimeOut: function () {}, clearInterval: function () {}
};

var color = {
    transparent: ["T"], black: ["G", 0], white: ["G", 1],
    red: ["RGB", 1, 0, 0], green: ["RGB", 0, 1, 0], blue: ["RGB", 0, 0, 1],
    cyan: ["CMYK", 1, 0, 0, 0], magenta: ["CMYK", 0, 1, 0, 0],
    yellow: ["CMYK", 0, 0, 1, 0], dkGray: ["G", 0.25], gray: ["G", 0.5],
    ltGray: ["G", 0.75]
};

(function () {
    var list = __pdf_init.fields || [];
    for (var i = 0; i < list.length; i++) {
        var f = list[i];
        __pdf_infos[f.n] = f;
        __pdf_vals[f.n] = f.v;
        __pdf_order.push(f.n);
    }
})();

function __pdf_lookup(name) {
    name = String(name);
    if (Object.prototype.hasOwnProperty.call(__pdf_infos, name)) return name;
    for (var i = 0; i < __pdf_order.length; i++) {
        var n = __pdf_order[i];
        if (__pdf_infos[n].p === name) return n;
    }
    return null;
}

function __pdf_setval(full, v) {
    v = (v === null || v === undefined) ? "" : String(v);
    __pdf_vals[full] = v;
    for (var i = 0; i < __pdf_fields.length; i++) {
        if (__pdf_fields[i].name === full) { __pdf_fields[i].value = v; return; }
    }
    __pdf_fields.push({ name: full, value: v });
}

function __pdf_numeric(s) {
    var t = String(s).replace(/^\s+|\s+$/g, "");
    if (!/^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/.test(t)) return null;
    return Number(t);
}

function Field(full) {
    Object.defineProperty(this, "name", { value: full, enumerable: true });
}
Object.defineProperty(Field.prototype, "value", {
    enumerable: true,
    get: function () {
        var s = __pdf_vals[this.name];
        if (__pdf_infos[this.name].num && s !== "") {
            var n = __pdf_numeric(s);
            if (n !== null) return n;
        }
        return s;
    },
    set: function (v) { __pdf_setval(this.name, v); }
});
Object.defineProperty(Field.prototype, "valueAsString", {
    get: function () { return __pdf_vals[this.name]; }
});
Object.defineProperty(Field.prototype, "type", {
    get: function () { return __pdf_infos[this.name].t; }
});
Object.defineProperty(Field.prototype, "readonly", {
    get: function () { return !!__pdf_infos[this.name].ro; }
});
Object.defineProperty(Field.prototype, "required", {
    get: function () { return !!__pdf_infos[this.name].rq; }
});
Field.prototype.display = 0;
Field.prototype.textColor = color.black;
Field.prototype.fillColor = color.transparent;
Field.prototype.setValue = function (v) { __pdf_setval(this.name, v); };
Field.prototype.getValue = function () { return this.value; };

var doc = {
    getField: function (name) {
        var full = __pdf_lookup(name);
        if (full === null) return null;
        if (!__pdf_objs[full]) __pdf_objs[full] = new Field(full);
        return __pdf_objs[full];
    },
    numFields: __pdf_order.length,
    getNthFieldName: function (i) {
        return (i >= 0 && i < __pdf_order.length) ? __pdf_order[i] : null;
    },
    calculate: true
};
var getField = function (n) { return doc.getField(n); };
globalThis.getField = getField;

var event = { rc: true, value: "" };
function __pdf_make_event(o) {
    var t = o.target === undefined ? null : o.target;
    event = {
        name: o.name, type: o.type || "Field", rc: true,
        value: o.value === undefined ? "" : o.value,
        target_name: t === null ? "" : t,
        target: t === null ? null : doc.getField(t),
        change: o.change || "", changeEx: "",
        willCommit: !!o.willCommit,
        selStart: o.selStart || 0, selEnd: o.selEnd || 0,
        fieldFull: false, commitKey: 0, modifier: false, shift: false,
        pageNum: o.pageNum
    };
    globalThis.event = event;
    return event;
}

var __pdf_out_value = "", __pdf_out_rc = true;
function __pdf_finalize() {
    __pdf_out_rc = event.rc !== false;
    var v = event.value;
    __pdf_out_value = (v === null || v === undefined) ? "" : String(v);
}
