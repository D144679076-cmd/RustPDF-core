//! Document snapshot handed to the JS runtime: AcroForm field values,
//! document-level scripts (`/Names /JavaScript`) and the `/AcroForm /CO`
//! calculation order.
//!
//! Independent of the `forms` feature so `js-actions` works on its own.

use crate::error::Result;
use crate::parser::objects::{PdfDict, PdfDocument, PdfObject};

use super::actions::{extract_js_from_action_dict, pdf_string_to_utf8};

/// One terminal AcroForm field as seen by scripts (`doc.getField`).
#[derive(Debug, Clone, PartialEq)]
pub struct JsField {
    /// Object number of the field dictionary (0 when unknown).
    pub id: u32,
    /// Fully qualified name (`parent.child`).
    pub full_name: String,
    /// Partial name (`/T`).
    pub partial_name: String,
    /// Acrobat `field.type`: `text`, `checkbox`, `radiobutton`, `combobox`,
    /// `listbox`, `button`, `signature`.
    pub kind: String,
    /// Current `/V` as text (empty when absent).
    pub value: String,
    /// `/Ff` bit 1.
    pub readonly: bool,
    /// `/Ff` bit 2.
    pub required: bool,
    /// The field's format/keystroke script uses `AFNumber_*`/`AFPercent_*`,
    /// so `field.value` returns a JS number like Acrobat.
    pub numeric: bool,
}

/// Everything the runtime needs to know about the document.
#[derive(Debug, Clone, Default)]
pub struct JsContext {
    /// Terminal fields in tree order.
    pub fields: Vec<JsField>,
    /// Document-level scripts, evaluated before every action script.
    pub doc_scripts: Vec<String>,
    /// Full names of fields in `/AcroForm /CO` order (tree order of the
    /// fields that own a calculate script when `/CO` is absent).
    pub calc_order: Vec<String>,
}

impl JsContext {
    /// Current value of a field by full or partial name.
    pub fn value_of(&self, name: &str) -> Option<&str> {
        self.field(name).map(|f| f.value.as_str())
    }

    /// Look up a field by full name, falling back to a unique partial name.
    pub fn field(&self, name: &str) -> Option<&JsField> {
        self.fields
            .iter()
            .find(|f| f.full_name == name)
            .or_else(|| self.fields.iter().find(|f| f.partial_name == name))
    }

    /// Replace the value of a field (full or partial name); returns its
    /// full name, or `None` when no such field exists.
    pub fn set_value(&mut self, name: &str, value: &str) -> Option<String> {
        let full = self.field(name)?.full_name.clone();
        if let Some(f) = self.fields.iter_mut().find(|f| f.full_name == full) {
            f.value = value.to_owned();
        }
        Some(full)
    }
}

/// Build the [`JsContext`] for `doc`.  Missing AcroForm / names tree is not
/// an error: the result is simply empty.
pub fn build_context(doc: &PdfDocument) -> Result<JsContext> {
    let mut ctx = JsContext::default();
    let catalog = match root_dict(doc)? {
        Some(c) => c,
        None => return Ok(ctx),
    };
    ctx.doc_scripts = doc_level_scripts(doc, &catalog)?;

    let acro = match catalog.get("AcroForm") {
        Some(o) => doc.resolve(o)?,
        None => return Ok(ctx),
    };
    let acro = match acro.as_dict() {
        Some(d) => d.clone(),
        None => return Ok(ctx),
    };
    let mut calc_ids: Vec<(String, bool)> = Vec::new();
    if let Some(f) = acro.get("Fields") {
        if let PdfObject::Array(arr) = doc.resolve(f)? {
            let mut walker = Walker {
                doc,
                out: &mut ctx.fields,
                calc: &mut calc_ids,
                budget: 100_000,
            };
            walker.walk(&arr, "", &Inherit::default(), 0)?;
        }
    }

    let mut order: Vec<String> = Vec::new();
    if let Some(co) = acro.get("CO") {
        if let PdfObject::Array(arr) = doc.resolve(co)? {
            for item in &arr {
                if let PdfObject::Reference(id, _) = item {
                    if let Some(f) = ctx.fields.iter().find(|f| f.id == *id) {
                        order.push(f.full_name.clone());
                    }
                }
            }
        }
    }
    if order.is_empty() {
        order = calc_ids
            .into_iter()
            .filter(|(_, has)| *has)
            .map(|(n, _)| n)
            .collect();
    }
    ctx.calc_order = order;
    Ok(ctx)
}

fn root_dict(doc: &PdfDocument) -> Result<Option<PdfDict>> {
    let root = match doc.trailer.get("Root") {
        Some(r) => r.clone(),
        None => return Ok(None),
    };
    Ok(doc.resolve(&root)?.as_dict().cloned())
}

/// Scripts under `/Root /Names /JavaScript` (name tree, `/Kids` aware).
fn doc_level_scripts(doc: &PdfDocument, catalog: &PdfDict) -> Result<Vec<String>> {
    let names = match catalog.get("Names") {
        Some(o) => doc.resolve(o)?,
        None => return Ok(vec![]),
    };
    let tree = match names.as_dict().and_then(|d| d.get("JavaScript")) {
        Some(o) => doc.resolve(o)?,
        None => return Ok(vec![]),
    };
    let mut out = Vec::new();
    if let Some(d) = tree.as_dict() {
        collect_name_tree(doc, d, &mut out, 0)?;
    }
    Ok(out)
}

fn collect_name_tree(
    doc: &PdfDocument,
    node: &PdfDict,
    out: &mut Vec<String>,
    depth: usize,
) -> Result<()> {
    if depth > 16 {
        return Ok(());
    }
    if let Some(n) = node.get("Names") {
        if let PdfObject::Array(arr) = doc.resolve(n)? {
            for pair in arr.chunks(2) {
                if let Some(action) = pair.get(1) {
                    let resolved = doc.resolve(action)?;
                    if let Some(d) = resolved.as_dict() {
                        out.extend(extract_js_from_action_dict(doc, d).unwrap_or_default());
                    }
                }
            }
        }
    }
    if let Some(k) = node.get("Kids") {
        if let PdfObject::Array(kids) = doc.resolve(k)? {
            for kid in &kids {
                let resolved = doc.resolve(kid)?;
                if let Some(d) = resolved.as_dict() {
                    collect_name_tree(doc, d, out, depth + 1)?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Default, Clone)]
struct Inherit {
    ft: Option<String>,
    ff: i64,
    value: Option<String>,
}

struct Walker<'a> {
    doc: &'a PdfDocument,
    out: &'a mut Vec<JsField>,
    /// `(full name, has /AA /C)` in tree order, for the no-`/CO` fallback.
    calc: &'a mut Vec<(String, bool)>,
    budget: usize,
}

impl Walker<'_> {
    fn walk(&mut self, arr: &[PdfObject], parent: &str, inh: &Inherit, depth: usize) -> Result<()> {
        if depth > 32 {
            return Ok(());
        }
        for item in arr {
            if self.budget == 0 {
                return Ok(());
            }
            self.budget -= 1;
            let id = match item {
                PdfObject::Reference(n, _) => *n,
                _ => 0,
            };
            let resolved = self.doc.resolve(item)?;
            let dict = match resolved.as_dict() {
                Some(d) => d,
                None => continue,
            };
            let partial = match dict.get("T") {
                Some(PdfObject::String(b)) => pdf_string_to_utf8(b),
                Some(PdfObject::Name(n)) => n.clone(),
                _ => String::new(),
            };
            let full = match (parent.is_empty(), partial.is_empty()) {
                (_, true) => parent.to_owned(),
                (true, false) => partial.clone(),
                (false, false) => format!("{parent}.{partial}"),
            };
            let mut inh2 = inh.clone();
            if let Some(PdfObject::Name(n)) = self.resolve_opt(dict.get("FT"))? {
                inh2.ft = Some(n);
            }
            if let Some(v) = self
                .resolve_opt(dict.get("Ff"))?
                .and_then(|o| o.as_integer())
            {
                inh2.ff = v;
            }
            if let Some(v) = self.field_value(dict.get("V"))? {
                inh2.value = Some(v);
            }
            let kids = match dict.get("Kids") {
                Some(k) => match self.doc.resolve(k)? {
                    PdfObject::Array(a) => a,
                    _ => vec![],
                },
                None => vec![],
            };
            let has_named_kid = self.any_named(&kids)?;
            if has_named_kid {
                self.walk(&kids, &full, &inh2, depth + 1)?;
                continue;
            }
            if let (Some(ft), false) = (inh2.ft.clone(), partial.is_empty()) {
                self.push_field(id, &full, &partial, &ft, &inh2, dict)?;
            }
        }
        Ok(())
    }

    fn any_named(&self, kids: &[PdfObject]) -> Result<bool> {
        for k in kids {
            let r = self.doc.resolve(k)?;
            if r.as_dict().is_some_and(|d| d.contains_key("T")) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn resolve_opt(&self, o: Option<&PdfObject>) -> Result<Option<PdfObject>> {
        match o {
            Some(o) => Ok(Some(self.doc.resolve(o)?)),
            None => Ok(None),
        }
    }

    fn field_value(&self, o: Option<&PdfObject>) -> Result<Option<String>> {
        Ok(match self.resolve_opt(o)? {
            Some(PdfObject::String(b)) => Some(pdf_string_to_utf8(&b)),
            Some(PdfObject::Name(n)) => Some(n),
            Some(PdfObject::Integer(i)) => Some(i.to_string()),
            Some(PdfObject::Real(r)) => Some(r.to_string()),
            _ => None,
        })
    }

    fn push_field(
        &mut self,
        id: u32,
        full: &str,
        partial: &str,
        ft: &str,
        inh: &Inherit,
        dict: &PdfDict,
    ) -> Result<()> {
        let kind = match ft {
            "Tx" => "text",
            "Ch" if inh.ff & (1 << 17) != 0 => "combobox",
            "Ch" => "listbox",
            "Btn" if inh.ff & (1 << 16) != 0 => "button",
            "Btn" if inh.ff & (1 << 15) != 0 => "radiobutton",
            "Btn" => "checkbox",
            "Sig" => "signature",
            _ => "text",
        };
        let mut numeric = false;
        let mut has_calc = false;
        if let Some(aa) = self.resolve_opt(dict.get("AA"))? {
            if let Some(aa) = aa.as_dict() {
                for key in ["F", "K"] {
                    for s in super::actions::aa_scripts(self.doc, aa, key) {
                        numeric |= s.contains("AFNumber_") || s.contains("AFPercent_");
                    }
                }
                has_calc = aa.contains_key("C");
            }
        }
        self.out.push(JsField {
            id,
            full_name: full.to_owned(),
            partial_name: partial.to_owned(),
            kind: kind.to_owned(),
            value: inh.value.clone().unwrap_or_default(),
            readonly: inh.ff & 1 != 0,
            required: inh.ff & 2 != 0,
            numeric,
        });
        self.calc.push((full.to_owned(), has_calc));
        Ok(())
    }
}
