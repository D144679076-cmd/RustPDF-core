//! Optional content (layers) — read + visibility evaluation.
//!
//! Implements the read side of ISO 32000-1 §8.11: the `/OCProperties`
//! dictionary in the catalog, optional content groups (`/OCG`) and optional
//! content membership dictionaries (`/OCMD`). [`OcgFilter`] evaluates the
//! *default configuration* (`/D`) into a per-group visibility map that the
//! content interpreter consults at `/BDC` / `/EMC` marked-content boundaries.
//!
//! Writing layer state lives in [`crate::document::ocg_write`]
//! (requires the `writer` feature). Rendering + interpreter integration live
//! in [`crate::content::interpreter`].
//!
//! Scope (v1): OCMD `/P` policies (`AllOn`/`AnyOn`/`AnyOff`/`AllOff`), `/BaseState`,
//! `/ON`, `/OFF`, `/Locked`, `/Order` (parsed for listing only), `/Intent`.
//! Usage-based visibility (`/Usage` dictionary) is not yet evaluated — the
//! `/Type /OCG` `/Usage` key is ignored, matching the common viewer subset.

use std::collections::HashMap;

use crate::error::Result;
use crate::parser::objects::{PdfDict, PdfDocument, PdfObject};

/// Catalog key for the optional-content properties dictionary.
const OC_PROPERTIES: &str = "OCProperties";
/// Default configuration dict key inside `/OCProperties`.
const DEFAULT_CONFIG: &str = "D";

/// A visibility policy value for an optional content group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Group is displayed (default).
    On,
    /// Group is hidden.
    Off,
}

/// A single optional content group, as listed in the document catalog.
#[derive(Debug, Clone)]
pub struct LayerInfo {
    /// Object number of the `/OCG` dictionary (stable handle for writes/UI).
    pub id: u32,
    /// Generation number of the `/OCG` object reference.
    pub gen: u16,
    /// Display name (`/Name`), if present.
    pub name: Option<String>,
    /// Current visibility under the default configuration.
    pub visible: bool,
    /// Whether the group is locked against UI switching (`/Locked`).
    pub locked: bool,
    /// Raw intent values (`/Intent` string or array).
    pub intents: Vec<String>,
}

/// Visibility map for the default configuration of a document's layers.
///
/// Built once per render/extraction pass from the document catalog; the
/// content interpreter consults it through
/// [`OcgFilter::oc_visibility`] at each `/BDC` and for each XObject
/// `/OC` entry.
#[derive(Debug, Clone, Default)]
pub struct OcgFilter {
    /// Object number → visibility for every group in `/OCProperties /OCGs`.
    visible: HashMap<u32, bool>,
    /// Whether any optional content was found (fast-path check for callers).
    present: bool,
}

impl OcgFilter {
    /// Build the default-configuration visibility filter from a document.
    ///
    /// Returns `None` when the catalog has no `/OCProperties` (the common
    /// case — callers skip evaluation entirely).
    pub fn from_document(doc: &PdfDocument) -> Option<Self> {
        let root_ref = doc.trailer.get("Root")?.clone();
        let catalog = doc.resolve(&root_ref).ok()?;
        let catalog = catalog.as_dict()?;
        let ocprops_ref = catalog.get(OC_PROPERTIES)?.clone();
        let ocprops = doc.resolve(&ocprops_ref).ok()?;
        let ocprops = ocprops.as_dict()?;

        // /OCGs is required (ISO 32000-1 Table 150).
        let ocgs_obj = doc.resolve(ocprops.get("OCGs")?).ok()?;
        let ocgs = match ocgs_obj {
            PdfObject::Array(a) => a,
            _ => return None,
        };

        let mut filter = OcgFilter {
            visible: HashMap::with_capacity(ocgs.len()),
            present: true,
        };

        // Base state: default ON (§8.11.4.2). /BaseState may be /OFF.
        let mut base = Policy::On;
        if let Some(cfg) = default_config(ocprops) {
            if let Some(PdfObject::Name(bs)) = cfg.get("BaseState") {
                if bs == "OFF" {
                    base = Policy::Off;
                }
            }
        }

        let mut on: Vec<u32> = Vec::new();
        let mut off: Vec<u32> = Vec::new();
        if let Some(cfg) = default_config(ocprops) {
            on = ref_ids(doc, cfg.get("ON"));
            off = ref_ids(doc, cfg.get("OFF"));
        }

        for group_ref in ocgs {
            let id = match group_ref {
                PdfObject::Reference(id, _) => id,
                _ => continue,
            };
            let mut policy = base;
            if on.contains(&id) {
                policy = Policy::On;
            } else if off.contains(&id) {
                policy = Policy::Off;
            }
            filter.visible.insert(id, policy == Policy::On);
        }

        Some(filter)
    }

    /// Whether the document declared any optional content.
    pub fn is_present(&self) -> bool {
        self.present
    }

    /// Whether a group is visible, looked up by object number.
    pub fn group_visible(&self, id: u32) -> bool {
        self.visible.get(&id).copied().unwrap_or(true)
    }

    /// Evaluate an optional content object (`/OC` entry).
    ///
    /// `oc_obj` is the raw `/OC` value from a marked-content property
    /// dictionary, XObject dictionary, or annotation dictionary. Returns:
    /// - `Some(false)` when the content is definitely hidden;
    /// - `Some(true)` when definitely visible;
    /// - `None` when no filter is loaded or the object is malformed
    ///   (treat malformed / absent optional content as visible).
    pub fn oc_visibility(&self, oc_obj: &PdfObject, doc: &PdfDocument) -> Option<bool> {
        if !self.present {
            return None;
        }
        let oc_dict = resolve_dict(doc, oc_obj)?;
        let oc_type = oc_dict.get("Type").and_then(|o| o.as_name()).unwrap_or("");
        match oc_type {
            "OCG" => {
                let id = as_ref_id(oc_obj)?;
                Some(self.group_visible(id))
            }
            "OCMD" => Some(self.evaluate_ocmd(&oc_dict, doc)),
            // Unknown /Type — treat as visible.
            _ => None,
        }
    }

    /// Evaluate an `/OCMD` membership dictionary (ISO 32000-1 Table 98).
    ///
    /// `/OCGs` is a single group reference or an array of them; `/P` is one of
    /// `AllOn`, `AnyOn` (default), `AnyOff`, `AllOff`. A membership with no
    /// resolvable members is visible. The non-standard `/Operation`
    /// (`Any`/`All`/`Rat`) key accepted by earlier versions is honoured only
    /// when `/P` is absent. `/VE` visibility expressions are not evaluated.
    fn evaluate_ocmd(&self, dict: &PdfDict, doc: &PdfDocument) -> bool {
        let members: Vec<PdfObject> = match dict.get("OCGs") {
            Some(o @ PdfObject::Reference(..)) => match doc.resolve(o) {
                Ok(PdfObject::Array(a)) => a,
                Ok(PdfObject::Dictionary(_)) => vec![o.clone()],
                _ => return true,
            },
            Some(o) => match doc.resolve(o) {
                Ok(PdfObject::Array(a)) => a,
                _ => return true,
            },
            None => return true,
        };
        // Visibility of each member that is a known group; unknown members
        // are skipped (they cannot vote).
        let states: Vec<bool> = members
            .iter()
            .filter_map(as_ref_id)
            .map(|id| self.group_visible(id))
            .collect();
        if states.is_empty() {
            return true;
        }
        if let Some(PdfObject::Name(p)) = dict.get("P") {
            return match p.as_str() {
                "AllOn" => states.iter().all(|v| *v),
                "AnyOff" => states.iter().any(|v| !*v),
                "AllOff" => states.iter().all(|v| !*v),
                _ => states.iter().any(|v| *v),
            };
        }
        match dict.get("Operation").and_then(|o| o.as_name()) {
            Some("All") => states.iter().all(|v| *v),
            Some("Rat") => {
                let (num, den) = match dict.get("P").and_then(|o| doc.resolve(o).ok()) {
                    Some(PdfObject::Array(p)) if p.len() == 2 => (
                        p[0].as_integer().unwrap_or(1),
                        p[1].as_integer().unwrap_or(1),
                    ),
                    _ => (1, 1),
                };
                if den <= 0 {
                    return true;
                }
                let visible = states.iter().filter(|v| **v).count() as i64;
                visible * den >= num * states.len() as i64
            }
            _ => states.iter().any(|v| *v),
        }
    }
}

/// List every optional content group in the document with its default-config
/// visibility state.
///
/// # Errors
/// Returns `Err` when the trailer `/Root` cannot be resolved or does not
/// resolve to a dictionary.
pub fn layers(doc: &PdfDocument) -> Result<Vec<LayerInfo>> {
    let mut out = Vec::new();
    let Some(filter) = OcgFilter::from_document(doc) else {
        return Ok(out);
    };
    let Some(ocprops) = oc_properties_dict(doc)? else {
        return Ok(out);
    };
    let Some(ocgs) = ocprops.get("OCGs") else {
        return Ok(out);
    };
    let ocgs = doc.resolve(ocgs)?;
    let PdfObject::Array(ocgs) = ocgs else {
        return Ok(out);
    };

    let locked = default_config(&ocprops)
        .map(|cfg| ref_ids(doc, cfg.get("Locked")))
        .unwrap_or_default();

    for group_ref in ocgs {
        let (id, gen) = match group_ref {
            PdfObject::Reference(id, gen) => (id, gen),
            _ => continue,
        };
        let dict = match resolve_dict(doc, &group_ref) {
            Some(d) => d,
            None => continue,
        };
        let name = match dict.get("Name") {
            Some(PdfObject::String(s)) => Some(String::from_utf8_lossy(s).into_owned()),
            _ => None,
        };
        let intents = match dict.get("Intent") {
            Some(PdfObject::Name(n)) => vec![n.to_string()],
            Some(PdfObject::Array(a)) => a
                .iter()
                .filter_map(|o| o.as_name().map(|n| n.to_string()))
                .collect(),
            _ => Vec::new(),
        };
        out.push(LayerInfo {
            id,
            gen,
            name,
            visible: filter.group_visible(id),
            locked: locked.contains(&id),
            intents,
        });
    }
    Ok(out)
}

/// Evaluate whether an annotation is visible under the default configuration.
///
/// Annotations carry their visibility in a `/OC` key whose value is an
/// optional content object (`/OCG` or `/OCMD`). Returns `true` when the
/// annotation has no `/OC` or optional content is not in play.
pub fn annotation_visible(filter: &OcgFilter, doc: &PdfDocument, annot: &PdfDict) -> bool {
    match annot.get("OC") {
        Some(oc_obj) => filter.oc_visibility(oc_obj, doc).unwrap_or(true),
        None => true,
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Resolve the `/OCProperties` dictionary from the catalog.
fn oc_properties_dict(doc: &PdfDocument) -> Result<Option<PdfDict>> {
    let root_ref = match doc.trailer.get("Root") {
        Some(r) => r.clone(),
        None => return Ok(None),
    };
    let catalog = doc.resolve(&root_ref)?;
    let catalog = match catalog.as_dict() {
        Some(d) => d,
        None => return Ok(None),
    };
    match catalog.get(OC_PROPERTIES) {
        Some(obj) => {
            let resolved = doc.resolve(obj)?;
            Ok(resolved.as_dict().cloned())
        }
        None => Ok(None),
    }
}

/// The default configuration dict (`/D`), if present.
fn default_config(ocprops: &PdfDict) -> Option<&PdfDict> {
    ocprops.get(DEFAULT_CONFIG).and_then(|o| o.as_dict())
}

/// Collect the object numbers from an array of references (or a single ref).
fn ref_ids(doc: &PdfDocument, obj: Option<&PdfObject>) -> Vec<u32> {
    let Some(obj) = obj else { return Vec::new() };
    let Ok(resolved) = doc.resolve(obj) else {
        return Vec::new();
    };
    match resolved {
        PdfObject::Array(a) => a.iter().filter_map(as_ref_id).collect(),
        other => as_ref_id(&other).into_iter().collect(),
    }
}

/// Object number of a reference (or an indirect-wrapped reference).
fn as_ref_id(obj: &PdfObject) -> Option<u32> {
    match obj {
        PdfObject::Reference(id, _) => Some(*id),
        _ => None,
    }
}

/// Resolve an object to a dictionary, if it is (or resolves to) one.
fn resolve_dict(doc: &PdfDocument, obj: &PdfObject) -> Option<PdfDict> {
    match obj {
        PdfObject::Dictionary(d) => Some(d.clone()),
        other => {
            let resolved = doc.resolve(other).ok()?;
            resolved.as_dict().cloned()
        }
    }
}
