//! Logical structure tree builder (ISO 32000-1 §14.7) — the write-side
//! counterpart of [`crate::document::structure`].
//!
//! Elements live in an arena ([`TagTree`]) so callers can hold stable
//! [`ElemId`] references while appending children incrementally. Call
//! [`TagTree::write`] once all elements are attached; it emits the
//! `StructTreeRoot` dictionary, every `StructElem`, the `MCR`/`OBJR` child
//! records, and the `ParentTree` number tree into a [`PdfWriter`].
//!
//! ParentTree keying follows §14.7.4.4: page *p* (with `/StructParents` = p)
//! maps key *p* to an array of structure-element references indexed by the
//! page's MCIDs (MCID *i* → array index *i*). Object references
//! (annotations, form fields) use their own `/StructParent` value as the key.

use std::collections::BTreeMap;

use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfObject};
use crate::writer::document::unicode_text_string;
use crate::writer::document::PdfWriter;

/// Reference to a structure element inside a [`TagTree`] arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ElemId(pub u32);

/// A child entry inside a structure element's `/K` array.
#[derive(Debug, Clone)]
pub enum StructChild {
    /// Nested structure element.
    Element(ElemId),
    /// Marked-content reference — content marked with `MCID` on page
    /// `page_index` (index into the page list passed to [`TagTree::write`]).
    Mcid {
        /// Index of the containing page (must match `page_ids` at write time).
        page_index: usize,
        /// The page-local marked-content ID.
        mcid: i32,
    },
    /// Object reference (`/Type /OBJR`) — for annotations, form fields, and
    /// XObjects. The caller must set `/StructParent` = `struct_parent` on the
    /// referenced object's dictionary.
    ObjRef {
        /// Object ID of the referenced annotation / field / XObject.
        obj_id: u32,
        /// The `/StructParent` value assigned to the referenced object.
        struct_parent: i32,
    },
}

/// A single structure element under construction.
#[derive(Debug, Clone, Default)]
pub struct StructElemData {
    /// Structure type (`/S`), e.g. `"P"`, `"H1"`, `"Table"`.
    pub role: String,
    /// Title (`/T`) — e.g. list-item label abbreviation.
    pub title: Option<String>,
    /// Language override (`/Lang`).
    pub lang: Option<String>,
    /// Alternative text (`/Alt`) — required for `Figure` under PDF/UA.
    pub alt: Option<String>,
    /// Replacement text (`/ActualText`).
    pub actual_text: Option<String>,
    /// Element ID (`/ID`).
    pub id: Option<String>,
    /// Attribute dictionaries (`/A`).
    pub attributes: Vec<PdfDict>,
    /// Children (`/K`): nested elements, MCIDs, object refs.
    pub children: Vec<StructChild>,
}

impl StructElemData {
    /// Create an element with the given structure type.
    pub fn new(role: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            ..Default::default()
        }
    }
}

/// Logical structure tree under construction (arena form).
///
/// The root element is created automatically with role `Document`.
#[derive(Debug, Clone)]
pub struct TagTree {
    nodes: Vec<StructElemData>,
    root: ElemId,
    role_map: Vec<(String, String)>,
}

impl Default for TagTree {
    fn default() -> Self {
        Self::new()
    }
}

impl TagTree {
    /// Create a tree with a `Document` root element.
    pub fn new() -> Self {
        let root = StructElemData::new("Document");
        Self {
            nodes: vec![root],
            root: ElemId(0),
            role_map: Vec::new(),
        }
    }

    /// The root element ID.
    pub fn root(&self) -> ElemId {
        self.root
    }

    /// Append a child element of `role` under `parent`; returns its ID.
    pub fn add_child(&mut self, parent: ElemId, role: impl Into<String>) -> Result<ElemId> {
        if parent.0 as usize >= self.nodes.len() {
            return Err(PdfError::invalid_structure(format!(
                "structure element {} does not exist",
                parent.0
            )));
        }
        let id = ElemId(self.nodes.len() as u32);
        self.nodes.push(StructElemData::new(role));
        self.nodes[parent.0 as usize]
            .children
            .push(StructChild::Element(id));
        Ok(id)
    }

    /// Immutable access to an element's data.
    pub fn elem(&self, id: ElemId) -> Result<&StructElemData> {
        self.nodes
            .get(id.0 as usize)
            .ok_or_else(|| PdfError::invalid_structure(format!("no element {}", id.0)))
    }

    /// Mutable access to an element's data.
    pub fn elem_mut(&mut self, id: ElemId) -> Result<&mut StructElemData> {
        self.nodes
            .get_mut(id.0 as usize)
            .ok_or_else(|| PdfError::invalid_structure(format!("no element {}", id.0)))
    }

    /// Register a custom structure type mapping to a standard role (`/RoleMap`).
    ///
    /// PDF/UA requires every non-standard `/S` value to resolve through the
    /// role map to one of the standard structure types.
    pub fn add_role_mapping(&mut self, custom: impl Into<String>, standard: impl Into<String>) {
        self.role_map.push((custom.into(), standard.into()));
    }

    /// Serialize the whole tree into `writer`.
    ///
    /// `page_ids[i]` must be the object ID of the page dictionary whose
    /// `/StructParents` value is `i`. Returns the `StructTreeRoot` object ID.
    pub fn write(&self, writer: &mut PdfWriter, page_ids: &[u32]) -> Result<u32> {
        // (page_index, mcid) → parent element object ID, for the ParentTree.
        let mut mcid_parents: BTreeMap<(usize, i32), u32> = BTreeMap::new();
        // struct_parent value → parent element object ID (OBJR entries).
        let mut obj_parents: BTreeMap<i32, u32> = BTreeMap::new();

        let root_obj_id = self.write_elem(
            self.root,
            None,
            writer,
            page_ids,
            &mut mcid_parents,
            &mut obj_parents,
        )?;

        // Validate MCIDs per page: they must form a dense 0..n-1 sequence so
        // the ParentTree array can be indexed by MCID.
        let mut per_page: BTreeMap<usize, Vec<(i32, u32)>> = BTreeMap::new();
        for ((page, mcid), elem) in &mcid_parents {
            per_page.entry(*page).or_default().push((*mcid, *elem));
        }
        let mut nums: Vec<(i64, PdfObject)> = Vec::new();
        for (page, mut entries) in per_page {
            if page >= page_ids.len() {
                return Err(PdfError::invalid_structure(format!(
                    "MCID references page {} but the document has {} pages",
                    page,
                    page_ids.len()
                )));
            }
            entries.sort_by_key(|(mcid, _)| *mcid);
            let expected: Vec<i32> = (0..entries.len() as i32).collect();
            let got: Vec<i32> = entries.iter().map(|(m, _)| *m).collect();
            if expected != got {
                return Err(PdfError::invalid_structure(format!(
                    "page {} has non-dense MCIDs {:?} (must be 0..n-1)",
                    page, got
                )));
            }
            let refs: Vec<PdfObject> = entries
                .iter()
                .map(|(_, elem)| PdfObject::Reference(*elem, 0))
                .collect();
            nums.push((page as i64, PdfObject::Array(refs)));
        }
        // OBJR entries: key = the object's /StructParent value.
        for (struct_parent, elem) in &obj_parents {
            nums.push((*struct_parent as i64, PdfObject::Reference(*elem, 0)));
        }
        // Number-tree keys must be sorted ascending (§7.9.7).
        nums.sort_by_key(|(k, _)| *k);

        let mut nums_dict = PdfDict::new();
        let mut nums_arr = Vec::with_capacity(nums.len() * 2);
        for (k, v) in nums {
            nums_arr.push(PdfObject::Integer(k));
            nums_arr.push(v);
        }
        nums_dict.insert("Nums".to_owned(), PdfObject::Array(nums_arr));
        let parent_tree_id = writer.add_object(PdfObject::Dictionary(nums_dict));

        let mut root_dict = PdfDict::new();
        root_dict.insert(
            "Type".to_owned(),
            PdfObject::Name("StructTreeRoot".to_owned()),
        );
        root_dict.insert(
            "K".to_owned(),
            PdfObject::Array(vec![PdfObject::Reference(root_obj_id, 0)]),
        );
        root_dict.insert(
            "ParentTree".to_owned(),
            PdfObject::Reference(parent_tree_id, 0),
        );
        root_dict.insert(
            "ParentTreeNextKey".to_owned(),
            PdfObject::Integer((page_ids.len() + obj_parents.len()) as i64),
        );
        if !self.role_map.is_empty() {
            let mut rm = PdfDict::new();
            for (custom, standard) in &self.role_map {
                rm.insert(custom.clone(), PdfObject::Name(standard.clone()));
            }
            root_dict.insert("RoleMap".to_owned(), PdfObject::Dictionary(rm));
        }
        Ok(writer.add_object(PdfObject::Dictionary(root_dict)))
    }

    /// Recursively serialize one element; returns its object ID.
    ///
    /// Uses `reserve_id` + `set_object` so `/P` (parent) is known to children
    /// before they are serialized.
    fn write_elem(
        &self,
        id: ElemId,
        parent_obj: Option<u32>,
        writer: &mut PdfWriter,
        page_ids: &[u32],
        mcid_parents: &mut BTreeMap<(usize, i32), u32>,
        obj_parents: &mut BTreeMap<i32, u32>,
    ) -> Result<u32> {
        let data = self.elem(id)?;
        if data.children.is_empty() {
            return Err(PdfError::invalid_structure(format!(
                "structure element {} ({}) has no children — empty elements are \
                 not allowed in a tagged PDF",
                id.0, data.role
            )));
        }

        let my_id = writer.reserve_id();

        // /K entries, resolved bottom-up (children serialize first).
        let mut k_entries: Vec<PdfObject> = Vec::new();
        for child in &data.children {
            k_entries.push(match child {
                StructChild::Element(child_id) => {
                    let child_obj = self.write_elem(
                        *child_id,
                        Some(my_id),
                        writer,
                        page_ids,
                        mcid_parents,
                        obj_parents,
                    )?;
                    PdfObject::Reference(child_obj, 0)
                }
                StructChild::Mcid { page_index, mcid } => {
                    if *mcid < 0 {
                        return Err(PdfError::invalid_structure(format!(
                            "negative MCID {} on page {}",
                            mcid, page_index
                        )));
                    }
                    if *page_index >= page_ids.len() {
                        return Err(PdfError::invalid_structure(format!(
                            "MCID references page {} but the document has {} pages",
                            page_index,
                            page_ids.len()
                        )));
                    }
                    // Parent of this content item = this element.
                    let prev = mcid_parents.insert((*page_index, *mcid), my_id);
                    if prev.is_some() {
                        return Err(PdfError::invalid_structure(format!(
                            "MCID {} on page {} is claimed by two structure elements",
                            mcid, page_index
                        )));
                    }
                    let mut mcr = PdfDict::new();
                    mcr.insert("Type".to_owned(), PdfObject::Name("MCR".to_owned()));
                    mcr.insert(
                        "Pg".to_owned(),
                        PdfObject::Reference(page_ids[*page_index], 0),
                    );
                    mcr.insert("MCID".to_owned(), PdfObject::Integer(*mcid as i64));
                    PdfObject::Dictionary(mcr)
                }
                StructChild::ObjRef {
                    obj_id,
                    struct_parent,
                } => {
                    if obj_parents.insert(*struct_parent, my_id).is_some() {
                        return Err(PdfError::invalid_structure(format!(
                            "StructParent value {} is used by two objects",
                            struct_parent
                        )));
                    }
                    let mut objr = PdfDict::new();
                    objr.insert("Type".to_owned(), PdfObject::Name("OBJR".to_owned()));
                    objr.insert("Obj".to_owned(), PdfObject::Reference(*obj_id, 0));
                    PdfObject::Dictionary(objr)
                }
            });
        }

        let mut dict = PdfDict::new();
        dict.insert("Type".to_owned(), PdfObject::Name("StructElem".to_owned()));
        dict.insert("S".to_owned(), PdfObject::Name(data.role.clone()));
        if let Some(parent) = parent_obj {
            dict.insert("P".to_owned(), PdfObject::Reference(parent, 0));
        }
        if let Some(title) = &data.title {
            dict.insert(
                "T".to_owned(),
                PdfObject::String(unicode_text_string(title)),
            );
        }
        if let Some(lang) = &data.lang {
            dict.insert(
                "Lang".to_owned(),
                PdfObject::String(unicode_text_string(lang)),
            );
        }
        if let Some(alt) = &data.alt {
            dict.insert(
                "Alt".to_owned(),
                PdfObject::String(unicode_text_string(alt)),
            );
        }
        if let Some(actual) = &data.actual_text {
            dict.insert(
                "ActualText".to_owned(),
                PdfObject::String(unicode_text_string(actual)),
            );
        }
        if let Some(elem_id) = &data.id {
            dict.insert(
                "ID".to_owned(),
                PdfObject::String(unicode_text_string(elem_id)),
            );
        }
        match data.attributes.len() {
            0 => {}
            1 => {
                dict.insert(
                    "A".to_owned(),
                    PdfObject::Dictionary(data.attributes[0].clone()),
                );
            }
            _ => {
                dict.insert(
                    "A".to_owned(),
                    PdfObject::Array(
                        data.attributes
                            .iter()
                            .map(|a| PdfObject::Dictionary(a.clone()))
                            .collect(),
                    ),
                );
            }
        }
        dict.insert("K".to_owned(), PdfObject::Array(k_entries));

        writer.set_object(my_id, PdfObject::Dictionary(dict));
        Ok(my_id)
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_with_paragraph(mcid: i32) -> TagTree {
        let mut tree = TagTree::new();
        let p = tree.add_child(tree.root(), "P").unwrap();
        tree.elem_mut(p).unwrap().children.push(StructChild::Mcid {
            page_index: 0,
            mcid,
        });
        tree
    }

    #[test]
    fn root_exists_by_default() {
        let tree = TagTree::new();
        assert_eq!(tree.root(), ElemId(0));
        assert_eq!(tree.elem(tree.root()).unwrap().role, "Document");
    }

    #[test]
    fn add_child_returns_incrementing_ids() {
        let mut tree = TagTree::new();
        let a = tree.add_child(tree.root(), "P").unwrap();
        let b = tree.add_child(a, "Span").unwrap();
        assert_eq!(a, ElemId(1));
        assert_eq!(b, ElemId(2));
        match &tree.elem(a).unwrap().children[0] {
            StructChild::Element(e) => assert_eq!(*e, b),
            other => panic!("expected element child, got {:?}", other),
        }
    }

    #[test]
    fn add_child_to_missing_element_errors() {
        let mut tree = TagTree::new();
        let err = tree.add_child(ElemId(99), "P").unwrap_err();
        assert!(matches!(err, PdfError::InvalidStructure { .. }));
    }

    #[test]
    fn write_produces_structtreeroot_with_parent_tree() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null); // placeholder page
        let tree = tree_with_paragraph(0);
        let root_id = tree.write(&mut writer, &[page_id]).unwrap();
        let obj = writer.get_object(root_id).unwrap();
        if let PdfObject::Dictionary(d) = obj {
            assert_eq!(
                d.get("Type"),
                Some(&PdfObject::Name("StructTreeRoot".to_owned()))
            );
            assert!(d.contains_key("K"));
            assert!(d.contains_key("ParentTree"));
            assert_eq!(d.get("ParentTreeNextKey"), Some(&PdfObject::Integer(1)));
        } else {
            panic!("expected dict");
        }
    }

    #[test]
    fn write_mcr_dict_references_page_and_mcid() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null);
        let root_id = tree_with_paragraph(0)
            .write(&mut writer, &[page_id])
            .unwrap();
        // Root dict /K [docElem]; docElem /K [pElem]; pElem /K [MCR];
        // MCR /MCID 0 /Pg page. Walk the three levels.
        let root_dict = match writer.get_object(root_id).unwrap() {
            PdfObject::Dictionary(d) => d.clone(),
            _ => panic!("dict"),
        };
        let doc_elem = match &root_dict.get("K").unwrap() {
            PdfObject::Array(a) => &a[0],
            _ => panic!("array"),
        };
        let doc_ref = match doc_elem {
            PdfObject::Reference(id, _) => *id,
            _ => panic!("ref"),
        };
        let doc_dict = match writer.get_object(doc_ref).unwrap() {
            PdfObject::Dictionary(d) => d.clone(),
            _ => panic!("dict"),
        };
        assert_eq!(
            doc_dict.get("S"),
            Some(&PdfObject::Name("Document".to_owned()))
        );
        let p_ref = match &doc_dict.get("K").unwrap() {
            PdfObject::Array(a) => match &a[0] {
                PdfObject::Reference(id, _) => *id,
                _ => panic!("ref"),
            },
            _ => panic!("array"),
        };
        let elem_dict = match writer.get_object(p_ref).unwrap() {
            PdfObject::Dictionary(d) => d.clone(),
            _ => panic!("dict"),
        };
        assert_eq!(elem_dict.get("S"), Some(&PdfObject::Name("P".to_owned())));
        match &elem_dict.get("K").unwrap() {
            PdfObject::Array(k) => match &k[0] {
                PdfObject::Dictionary(mcr) => {
                    assert_eq!(mcr.get("Type"), Some(&PdfObject::Name("MCR".to_owned())));
                    assert_eq!(mcr.get("MCID"), Some(&PdfObject::Integer(0)));
                    assert_eq!(mcr.get("Pg"), Some(&PdfObject::Reference(page_id, 0)));
                }
                other => panic!("expected MCR dict, got {:?}", other),
            },
            other => panic!("expected array, got {:?}", other),
        }
    }

    #[test]
    fn write_rejects_mcid_beyond_page_count() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null);
        let mut tree = TagTree::new();
        let p = tree.add_child(tree.root(), "P").unwrap();
        tree.elem_mut(p).unwrap().children.push(StructChild::Mcid {
            page_index: 5,
            mcid: 0,
        });
        let err = tree.write(&mut writer, &[page_id]).unwrap_err();
        assert!(matches!(err, PdfError::InvalidStructure { .. }));
    }

    #[test]
    fn write_rejects_negative_mcid() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null);
        let err = tree_with_paragraph(-1)
            .write(&mut writer, &[page_id])
            .unwrap_err();
        assert!(matches!(err, PdfError::InvalidStructure { .. }));
    }

    #[test]
    fn write_rejects_duplicate_mcid() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null);
        let mut tree = TagTree::new();
        let a = tree.add_child(tree.root(), "P").unwrap();
        let b = tree.add_child(tree.root(), "P").unwrap();
        for e in [a, b] {
            tree.elem_mut(e).unwrap().children.push(StructChild::Mcid {
                page_index: 0,
                mcid: 0,
            });
        }
        let err = tree.write(&mut writer, &[page_id]).unwrap_err();
        assert!(matches!(err, PdfError::InvalidStructure { .. }));
    }

    #[test]
    fn write_rejects_non_dense_mcids() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null);
        let mut tree = TagTree::new();
        let p = tree.add_child(tree.root(), "P").unwrap();
        for mcid in [0, 2] {
            tree.elem_mut(p).unwrap().children.push(StructChild::Mcid {
                page_index: 0,
                mcid,
            });
        }
        let err = tree.write(&mut writer, &[page_id]).unwrap_err();
        assert!(err.to_string().contains("non-dense"));
    }

    #[test]
    fn write_rejects_empty_element() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null);
        let tree = TagTree::new(); // root with no children
        let err = tree.write(&mut writer, &[page_id]).unwrap_err();
        assert!(err.to_string().contains("no children"));
    }

    #[test]
    fn write_emits_role_map_and_parent_refs() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null);
        let mut tree = TagTree::new();
        tree.add_role_mapping("MyHeading", "H1");
        let h = tree.add_child(tree.root(), "MyHeading").unwrap();
        tree.elem_mut(h).unwrap().children.push(StructChild::Mcid {
            page_index: 0,
            mcid: 0,
        });
        let root_id = tree.write(&mut writer, &[page_id]).unwrap();
        let root_dict = match writer.get_object(root_id).unwrap() {
            PdfObject::Dictionary(d) => d.clone(),
            _ => panic!("dict"),
        };
        match root_dict.get("RoleMap") {
            Some(PdfObject::Dictionary(rm)) => {
                assert_eq!(rm.get("MyHeading"), Some(&PdfObject::Name("H1".to_owned())));
            }
            other => panic!("expected RoleMap dict, got {:?}", other),
        }
    }

    #[test]
    fn objr_child_records_struct_parent_key() {
        let mut writer = PdfWriter::new();
        let page_id = writer.add_object(PdfObject::Null);
        let annot_id = writer.add_object(PdfObject::Null);
        let mut tree = TagTree::new();
        let p = tree.add_child(tree.root(), "P").unwrap();
        tree.elem_mut(p)
            .unwrap()
            .children
            .push(StructChild::ObjRef {
                obj_id: annot_id,
                struct_parent: 7,
            });
        tree.write(&mut writer, &[page_id]).unwrap();
        // ParentTree must contain key 7 → ref to the P element.
        // ParentTreeNextKey = pages(1) + objs(1) = 2.
        // Walk all pool objects to find the ParentTree dict.
        let mut found_key = false;
        for id in writer.all_ids() {
            if let Some(PdfObject::Dictionary(d)) = writer.get_object(id) {
                if let Some(PdfObject::Array(nums)) = d.get("Nums") {
                    for pair in nums.chunks(2) {
                        if pair[0] == PdfObject::Integer(7) {
                            found_key = true;
                        }
                    }
                }
            }
        }
        assert!(found_key, "ParentTree missing StructParent key 7");
    }
}
