//! PDF/A validation checks (ISO 19005), called by the `validate_pdfa_*` functions.

use super::pdfa::PdfAViolation;
use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfDocument, PdfObject};

// ─────────────────────────────────────────────────────────────────────────────
// Validation helpers
// ─────────────────────────────────────────────────────────────────────────────

fn resolve_root(doc: &PdfDocument) -> Result<PdfDict> {
    let root_ref = doc
        .trailer
        .get("Root")
        .ok_or_else(|| PdfError::invalid_structure("no /Root in document trailer"))?;
    let root_obj = doc.resolve(root_ref)?;
    match root_obj {
        PdfObject::Dictionary(d) => Ok(d),
        _ => Err(PdfError::invalid_structure(
            "document /Root is not a dictionary",
        )),
    }
}

pub(super) fn check_encryption(doc: &PdfDocument, v: &mut Vec<PdfAViolation>) -> Result<()> {
    if doc.trailer.contains_key("Encrypt") {
        v.push(PdfAViolation {
            rule: "6.1.1".to_owned(),
            description: "PDF/A does not permit encryption".to_owned(),
            obj_id: None,
        });
    }
    Ok(())
}

pub(super) fn check_no_javascript(doc: &PdfDocument, v: &mut Vec<PdfAViolation>) -> Result<()> {
    let root_dict = resolve_root(doc)?;
    if let Some(names_ref) = root_dict.get("Names") {
        let names_obj = doc.resolve(names_ref)?;
        if let Some(names_dict) = names_obj.as_dict() {
            if names_dict.contains_key("JavaScript") {
                v.push(PdfAViolation {
                    rule: "6.6.1".to_owned(),
                    description: "JavaScript is not permitted in PDF/A".to_owned(),
                    obj_id: None,
                });
            }
        }
    }
    Ok(())
}

pub(super) fn check_output_intents(doc: &PdfDocument, v: &mut Vec<PdfAViolation>) -> Result<()> {
    let root_dict = resolve_root(doc)?;
    if !root_dict.contains_key("OutputIntents") {
        v.push(PdfAViolation {
            rule: "6.2.3".to_owned(),
            description: "/OutputIntents with ICC profile required for PDF/A".to_owned(),
            obj_id: None,
        });
    }
    Ok(())
}

pub(super) fn check_xmp_metadata(
    doc: &PdfDocument,
    part: u8,
    v: &mut Vec<PdfAViolation>,
) -> Result<()> {
    let root_dict = resolve_root(doc)?;
    if !root_dict.contains_key("Metadata") {
        v.push(PdfAViolation {
            rule: "6.7.2".to_owned(),
            description: format!(
                "XMP metadata stream (/Metadata) required in catalog for PDF/A-{}b",
                part
            ),
            obj_id: None,
        });
    }
    Ok(())
}

pub(super) fn check_no_transparency(doc: &PdfDocument, v: &mut Vec<PdfAViolation>) -> Result<()> {
    use crate::document::catalog::Catalog;

    let catalog = match Catalog::from_document(doc) {
        Ok(c) => c,
        Err(_) => return Ok(()),
    };

    for i in 0..catalog.page_count {
        let page_dict = match catalog.get_page_dict(doc, i) {
            Ok(d) => d,
            Err(_) => continue,
        };

        let resources = match page_dict.get("Resources") {
            Some(r) => match doc.resolve(r) {
                Ok(obj) => obj,
                Err(_) => continue,
            },
            None => continue,
        };

        let ext_gstate = match resources.as_dict().and_then(|d| d.get("ExtGState")) {
            Some(egs_ref) => match doc.resolve(egs_ref) {
                Ok(PdfObject::Dictionary(d)) => d,
                _ => continue,
            },
            None => continue,
        };

        for (gs_name, gs_ref) in &ext_gstate {
            let gs_obj = match doc.resolve(gs_ref) {
                Ok(o) => o,
                Err(_) => continue,
            };
            let gs_dict = match gs_obj.as_dict() {
                Some(d) => d.clone(),
                None => continue,
            };

            // Check blend mode — must be /Normal for PDF/A-1b.
            if let Some(PdfObject::Name(bm)) = gs_dict.get("BM") {
                if bm != "Normal" {
                    v.push(PdfAViolation {
                        rule: "6.4.1".to_owned(),
                        description: format!(
                            "ExtGState '{}' uses blend mode '{}'; only Normal allowed in PDF/A-1b",
                            gs_name, bm
                        ),
                        obj_id: match gs_ref {
                            PdfObject::Reference(n, _) => Some(*n),
                            _ => None,
                        },
                    });
                }
            }

            // Check opacity — /ca and /CA must be 1.0.
            for key in &["ca", "CA"] {
                let opacity = match gs_dict.get(*key) {
                    Some(PdfObject::Real(f)) => Some(*f),
                    Some(PdfObject::Integer(n)) => Some(*n as f64),
                    _ => None,
                };
                if let Some(alpha) = opacity {
                    if (alpha - 1.0).abs() > f64::EPSILON {
                        v.push(PdfAViolation {
                            rule: "6.4.1".to_owned(),
                            description: format!(
                                "ExtGState '{}' has /{} = {}; transparency not allowed in PDF/A-1b",
                                gs_name, key, alpha
                            ),
                            obj_id: match gs_ref {
                                PdfObject::Reference(n, _) => Some(*n),
                                _ => None,
                            },
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn check_no_external_streams(
    doc: &PdfDocument,
    v: &mut Vec<PdfAViolation>,
) -> Result<()> {
    // Walk all known object IDs and check for /F (external file stream) in stream dicts.
    let max_id = doc.max_object_id();
    for id in 1..=max_id {
        let obj = match doc.get_object(id) {
            Ok(o) => o,
            Err(_) => continue,
        };
        if let PdfObject::Stream(s) = &obj {
            if s.dict.contains_key("F") {
                v.push(PdfAViolation {
                    rule: "6.1.3".to_owned(),
                    description: format!(
                        "Stream object {} uses external file (/F); not allowed in PDF/A",
                        id
                    ),
                    obj_id: Some(id),
                });
            }
        }
    }
    Ok(())
}
