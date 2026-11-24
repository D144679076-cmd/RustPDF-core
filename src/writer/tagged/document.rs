//! High-level tagged-document builder — assembles a complete PDF/UA
//! document (structure tree + marked content + catalog metadata) on top of
//! [`PdfWriter`], [`PageBuilder`], and [`ContentBuilder`].
//!
//! Typical flow:
//!
//! ```ignore
//! let mut doc = TaggedDocument::new("en-US")?;
//! doc.set_title("Report");
//! doc.add_page(595.0, 842.0)?;
//! doc.page_mut(0)?.add_font("F1", font_id);
//! doc.begin_tag(0, "H1")?;
//! doc.tagged_text(0, "H1", "F1", 18.0, 72.0, 720.0, "Chapter 1")?;
//! doc.begin_tag(0, "P")?;
//! doc.tagged_text(0, "P", "F1", 12.0, 72.0, 690.0, "Hello")?;
//! doc.end_tag(0)?;
//! doc.end_tag(0)?;
//! let bytes = doc.finish()?;
//! ```
//!
//! Model (§14.7):
//! - `begin_tag` emits a container `BMC` and creates a structure element.
//! - `begin_content_item` emits `BDC <</MCID n>>`; the MCID binds the drawn
//!   content to the innermost open structure element via an `MCR` entry.
//! - `finish` writes pages (with `/StructParents`), the `StructTreeRoot`,
//!   and a catalog with `/Lang`, `/MarkInfo /Marked true`,
//!   `/ViewerPreferences /DisplayDocTitle true`, and PDF/UA XMP metadata.
//!
//! PDF/UA-2 output (ISO 14289-2) is opt-in via [`TaggedDocument::new_ua2`]:
//! the writer switches to `EmitVersion::V2_0` and the XMP declares
//! `pdfuaid:rev=2020`.

use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfObject};
use crate::writer::content_builder::ContentBuilder;
use crate::writer::document::{EmitVersion, PdfWriter};
use crate::writer::page::PageBuilder;
use crate::writer::streams::make_flate_stream;
use crate::writer::tagged::tree::{ElemId, StructChild, TagTree};

/// An open structure element awaiting `end_tag`.
#[derive(Debug)]
struct OpenTag {
    elem: ElemId,
    /// Page the tag was opened on (container tags can span pages, but the
    /// nesting discipline is enforced per-tag).
    page: usize,
    /// Open content item MCID, if `begin_content_item` was called.
    mcid: Option<i32>,
}

/// A page under construction: page dictionary resources + content stream.
#[derive(Debug, Default)]
pub struct TaggedPage {
    /// Page dictionary builder (fonts, XObjects, boxes).
    pub builder: PageBuilder,
    /// Content stream builder (drawing + marked-content operators).
    pub content: ContentBuilder,
    /// Next MCID to allocate on this page.
    pub(crate) mcid_next: i32,
}

impl TaggedPage {
    /// Register a font resource so content streams can reference it.
    pub fn add_font(&mut self, name: impl Into<String>, obj_id: u32) -> &mut Self {
        self.builder.add_font(name, obj_id);
        self
    }

    /// Register an XObject resource (image or form).
    pub fn add_xobject(&mut self, name: impl Into<String>, obj_id: u32) -> &mut Self {
        self.builder.add_xobject(name, obj_id);
        self
    }
}

/// Builder for a complete tagged (PDF/UA) document.
#[derive(Debug)]
pub struct TaggedDocument {
    writer: PdfWriter,
    tree: TagTree,
    pages: Vec<TaggedPage>,
    open: Vec<OpenTag>,
    lang: String,
    title: Option<String>,
    author: Option<String>,
    /// `pdfuaid:rev` value written into the XMP (2014 = UA-1, 2020 = UA-2).
    ua_rev: u16,
    /// Counter for OBJR `/StructParent` values (offset by page count).
    obj_refs: usize,
}

impl TaggedDocument {
    /// Create a PDF/UA-1 document in language `lang` (e.g. `"en-US"`).
    ///
    /// `/Lang` is mandatory under PDF/UA, so an empty string is rejected.
    /// Requires an Enterprise license when the `crypto` feature is enabled.
    pub fn new(lang: &str) -> Result<Self> {
        Self::with_rev(lang, 2014, EmitVersion::V1_7)
    }

    /// Create a PDF/UA-2 document (ISO 14289-2, 2020 revision).
    ///
    /// Same as [`new`](Self::new) but the writer emits PDF 2.0 and the XMP
    /// declares `pdfuaid:rev=2020`.
    pub fn new_ua2(lang: &str) -> Result<Self> {
        Self::with_rev(lang, 2020, EmitVersion::V2_0)
    }

    fn with_rev(lang: &str, rev: u16, version: EmitVersion) -> Result<Self> {
        #[cfg(feature = "crypto")]
        crate::license::require(crate::license::Tier::Enterprise, "pdfua")?;
        if lang.is_empty() {
            return Err(PdfError::invalid_structure(
                "PDF/UA requires a non-empty document /Lang",
            ));
        }
        let mut writer = PdfWriter::new();
        writer.set_emit_version(version);
        Ok(Self {
            writer,
            tree: TagTree::new(),
            pages: Vec::new(),
            open: Vec::new(),
            lang: lang.to_owned(),
            title: None,
            author: None,
            ua_rev: rev,
            obj_refs: 0,
        })
    }

    /// Set the document title (XMP `dc:title`, required by PDF/UA).
    pub fn set_title(&mut self, title: impl Into<String>) -> &mut Self {
        self.title = Some(title.into());
        self
    }

    /// Set the document author (XMP `dc:creator`).
    pub fn set_author(&mut self, author: impl Into<String>) -> &mut Self {
        self.author = Some(author.into());
        self
    }

    /// Register a custom structure type mapping (goes into `/RoleMap`).
    pub fn add_role_mapping(&mut self, custom: impl Into<String>, standard: impl Into<String>) {
        self.tree.add_role_mapping(custom, standard);
    }

    /// Read access to the structure tree arena (e.g. to look up elements).
    pub fn tree(&self) -> &TagTree {
        &self.tree
    }

    /// Mutable access to the structure tree arena (e.g. to attach `/Alt`
    /// text to an element after its content was tagged).
    pub fn tree_mut(&mut self) -> &mut TagTree {
        &mut self.tree
    }

    /// Add a page; returns its index for all page-scoped calls.
    pub fn add_page(&mut self, width: f64, height: f64) -> Result<usize> {
        if self.obj_refs > 0 {
            return Err(PdfError::invalid_structure(
                "add all pages before object references — /StructParent values \
                 for objects are assigned relative to the final page count",
            ));
        }
        let page = TaggedPage {
            builder: PageBuilder::new(width, height),
            content: ContentBuilder::new(),
            mcid_next: 0,
        };
        self.pages.push(page);
        Ok(self.pages.len() - 1)
    }

    /// Mutable access to a page for fonts, XObjects, and raw drawing.
    pub fn page_mut(&mut self, index: usize) -> Result<&mut TaggedPage> {
        self.pages
            .get_mut(index)
            .ok_or_else(|| PdfError::invalid_structure(format!("page {} does not exist", index)))
    }

    /// Begin a structure element (`BMC` + tree node) nested under the
    /// current open tag, or under the `Document` root when none is open.
    pub fn begin_tag(&mut self, page: usize, role: impl Into<String>) -> Result<()> {
        self.check_page(page)?;
        let parent = match self.open.last() {
            Some(t) => t.elem,
            None => self.tree.root(),
        };
        let elem = self.tree.add_child(parent, role)?;
        self.open.push(OpenTag {
            elem,
            page,
            mcid: None,
        });
        self.pages[page].content.begin_marked_content("S");
        Ok(())
    }

    /// End the innermost open structure tag (emits `EMC`).
    pub fn end_tag(&mut self, page: usize) -> Result<()> {
        match self.open.last() {
            None => {
                return Err(PdfError::invalid_structure(
                    "end_tag called with no open tag",
                ));
            }
            Some(top) if top.page != page => {
                return Err(PdfError::invalid_structure(format!(
                    "end_tag on page {} but the open tag belongs to page {}",
                    page, top.page
                )));
            }
            _ => {}
        }
        let OpenTag { elem, mcid, .. } = self
            .open
            .pop()
            .ok_or_else(|| PdfError::invalid_structure("end_tag called with no open tag"))?;
        if let Some(mcid) = mcid {
            // Content item closed implicitly: bind it before ending the tag.
            self.tree.elem_mut(elem)?.children.push(StructChild::Mcid {
                page_index: page,
                mcid,
            });
        }
        self.pages[page].content.end_marked_content();
        Ok(())
    }

    /// Begin a tagged content item on `page`: emits `BDC <</MCID n>>` and
    /// returns the MCID. The item binds to the innermost open tag, which
    /// must be on the same page. Nested content items are not allowed.
    pub fn begin_content_item(&mut self, page: usize, role: &str) -> Result<i32> {
        let top = self.open.last_mut().ok_or_else(|| {
            PdfError::invalid_structure(
                "begin_content_item requires an open tag (call begin_tag first)",
            )
        })?;
        if top.page != page {
            return Err(PdfError::invalid_structure(format!(
                "begin_content_item on page {} but the open tag belongs to page {}",
                page, top.page
            )));
        }
        if top.mcid.is_some() {
            return Err(PdfError::invalid_structure(
                "a content item is already open on the current tag — close it \
                 with end_content_item first",
            ));
        }
        let mcid = self.pages[page].mcid_next;
        self.pages[page].mcid_next += 1;
        self.pages[page].content.begin_tagged(role, mcid);
        top.mcid = Some(mcid);
        Ok(mcid)
    }

    /// End the open content item on `page` (emits `EMC`) and bind its MCID
    /// to the innermost open structure element.
    pub fn end_content_item(&mut self, page: usize) -> Result<()> {
        let top = self.open.last_mut().ok_or_else(|| {
            PdfError::invalid_structure("end_content_item called with no open tag")
        })?;
        if top.page != page {
            return Err(PdfError::invalid_structure(format!(
                "end_content_item on page {} but the open tag belongs to page {}",
                page, top.page
            )));
        }
        let mcid = top
            .mcid
            .take()
            .ok_or_else(|| PdfError::invalid_structure("no open content item on this tag"))?;
        self.pages[page].content.end_marked_content();
        let elem = top.elem;
        self.tree.elem_mut(elem)?.children.push(StructChild::Mcid {
            page_index: page,
            mcid,
        });
        Ok(())
    }

    /// Convenience: one leaf tag wrapping a single text run.
    ///
    /// Equivalent to `begin_tag` → `begin_content_item` → BT/Tf/Td/Tj/ET →
    /// `end_content_item` → `end_tag`.
    // Public convenience signature kept flat (page, role, font, size, x, y, text).
    #[allow(clippy::too_many_arguments)]
    pub fn tagged_text(
        &mut self,
        page: usize,
        role: &str,
        font: &str,
        size: f64,
        x: f64,
        y: f64,
        text: &str,
    ) -> Result<()> {
        self.begin_tag(page, role)?;
        self.begin_content_item(page, role)?;
        let p = &mut self.pages[page];
        p.content
            .begin_text()
            .set_font(font, size)
            .move_text_pos(x, y)
            .show_text_str(text)
            .end_text();
        self.end_content_item(page)?;
        self.end_tag(page)
    }

    /// Reference an existing object (annotation, form field, XObject) from
    /// the structure under the innermost open tag.
    ///
    /// Returns the `/StructParent` value the caller must set on the object's
    /// dictionary.
    pub fn add_object_ref(&mut self, page: usize, obj_id: u32) -> Result<i32> {
        if self.open.is_empty() {
            return Err(PdfError::invalid_structure(
                "add_object_ref requires an open tag",
            ));
        }
        self.check_page(page)?;
        let struct_parent = self.pages.len() as i32 + self.obj_refs as i32;
        self.obj_refs += 1;
        let top = self.open.last().unwrap();
        self.tree
            .elem_mut(top.elem)?
            .children
            .push(StructChild::ObjRef {
                obj_id,
                struct_parent,
            });
        Ok(struct_parent)
    }

    /// Finalize the document: writes pages, the structure tree, XMP
    /// metadata, and the catalog; returns the serialized PDF bytes.
    pub fn finish(self) -> Result<Vec<u8>> {
        // Fail closed on unbalanced structure.
        if let Some(top) = self.open.last() {
            return Err(PdfError::invalid_structure(format!(
                "tag opened on page {} was never closed",
                top.page
            )));
        }
        for (i, p) in self.pages.iter().enumerate() {
            if p.content.marked_content_depth() > 0 {
                return Err(PdfError::invalid_structure(format!(
                    "page {} has an unclosed marked-content sequence",
                    i
                )));
            }
        }

        // Pages tree + page dicts with /StructParents = index.
        if self.pages.is_empty() {
            return Err(PdfError::invalid_structure(
                "a tagged document needs at least one page",
            ));
        }
        let TaggedDocument {
            mut writer,
            tree,
            pages,
            lang,
            title,
            author,
            ua_rev,
            ..
        } = self;

        // Reserve the pages-tree ID first so pages can reference it.
        let pages_tree_id = writer.reserve_id();
        let mut page_ids: Vec<u32> = Vec::with_capacity(pages.len());
        for (i, mut p) in pages.into_iter().enumerate() {
            p.builder.set_struct_parents(i as i32);
            let content_bytes = p.content.build();
            if !content_bytes.is_empty() {
                p.builder.add_content(content_bytes);
            }
            page_ids.push(p.builder.build(pages_tree_id, &mut writer)?);
        }
        let count = page_ids.len() as i64;
        let mut pages_dict = PdfDict::new();
        pages_dict.insert("Type".to_owned(), PdfObject::Name("Pages".to_owned()));
        pages_dict.insert(
            "Kids".to_owned(),
            PdfObject::Array(
                page_ids
                    .iter()
                    .map(|id| PdfObject::Reference(*id, 0))
                    .collect(),
            ),
        );
        pages_dict.insert("Count".to_owned(), PdfObject::Integer(count));
        writer.set_object(pages_tree_id, PdfObject::Dictionary(pages_dict));

        // Structure tree.
        let struct_tree_id = tree.write(&mut writer, &page_ids)?;

        // XMP metadata (PDF/UA declaration + document info).
        let xmp =
            crate::compliance::xmp::build_pdfua_xmp(title.as_deref(), author.as_deref(), ua_rev);
        let mut meta_dict = PdfDict::new();
        meta_dict.insert("Type".to_owned(), PdfObject::Name("Metadata".to_owned()));
        meta_dict.insert("Subtype".to_owned(), PdfObject::Name("XML".to_owned()));
        let metadata = make_flate_stream(xmp.as_bytes(), meta_dict)?;
        let metadata_id = writer.add_object(PdfObject::Stream(Box::new(metadata)));

        // Catalog.
        let mut mark_info = PdfDict::new();
        mark_info.insert("Marked".to_owned(), PdfObject::Boolean(true));
        let mut viewer_prefs = PdfDict::new();
        viewer_prefs.insert("DisplayDocTitle".to_owned(), PdfObject::Boolean(true));
        let mut catalog = PdfDict::new();
        catalog.insert("Type".to_owned(), PdfObject::Name("Catalog".to_owned()));
        catalog.insert("Pages".to_owned(), PdfObject::Reference(pages_tree_id, 0));
        catalog.insert(
            "Lang".to_owned(),
            PdfObject::String(crate::writer::document::unicode_text_string(&lang)),
        );
        catalog.insert("MarkInfo".to_owned(), PdfObject::Dictionary(mark_info));
        catalog.insert(
            "StructTreeRoot".to_owned(),
            PdfObject::Reference(struct_tree_id, 0),
        );
        catalog.insert(
            "ViewerPreferences".to_owned(),
            PdfObject::Dictionary(viewer_prefs),
        );
        catalog.insert("Metadata".to_owned(), PdfObject::Reference(metadata_id, 0));
        let catalog_id = writer.add_object(PdfObject::Dictionary(catalog));

        // Info dictionary.
        let mut info = PdfDict::new();
        info.insert(
            "Creator".to_owned(),
            PdfObject::String(b"pdf-core".to_vec()),
        );
        if let Some(title) = &title {
            info.insert(
                "Title".to_owned(),
                PdfObject::String(crate::writer::document::unicode_text_string(title)),
            );
        }
        if let Some(author) = &author {
            info.insert(
                "Author".to_owned(),
                PdfObject::String(crate::writer::document::unicode_text_string(author)),
            );
        }
        let info_id = writer.add_object(PdfObject::Dictionary(info));

        writer.serialize_all(catalog_id, Some(info_id), None)
    }

    fn check_page(&self, page: usize) -> Result<()> {
        if page >= self.pages.len() {
            return Err(PdfError::invalid_structure(format!(
                "page {} does not exist (document has {} pages)",
                page,
                self.pages.len()
            )));
        }
        Ok(())
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::{validate_pdfua_1, validate_pdfua_2};
    use crate::document::structure::parse_struct_tree;
    use crate::parser::objects::PdfDocument;

    /// Build a minimal one-page tagged document with H1 + P.
    fn minimal_doc() -> Result<TaggedDocument> {
        let mut doc = TaggedDocument::new("en-US")?;
        doc.set_title("Tagged Report");
        doc.set_author("pdf-core");
        doc.add_page(595.0, 842.0)?;
        doc.page_mut(0)?.add_font("F1", 0);
        doc.tagged_text(0, "H1", "F1", 18.0, 72.0, 720.0, "Chapter 1")?;
        doc.tagged_text(0, "P", "F1", 12.0, 72.0, 690.0, "Hello world")?;
        Ok(doc)
    }

    fn finish_minimal() -> Vec<u8> {
        minimal_doc().unwrap().finish().unwrap()
    }

    #[test]
    fn empty_lang_rejected() {
        let err = TaggedDocument::new("").unwrap_err();
        assert!(matches!(err, PdfError::InvalidStructure { .. }));
    }

    #[test]
    fn page_out_of_range_rejected() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        let err = doc.begin_tag(3, "P").unwrap_err();
        assert!(matches!(err, PdfError::InvalidStructure { .. }));
    }

    #[test]
    fn content_item_requires_open_tag() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        let err = doc.begin_content_item(0, "P").unwrap_err();
        assert!(err.to_string().contains("begin_tag"));
    }

    #[test]
    fn nested_content_item_rejected() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        doc.begin_tag(0, "P").unwrap();
        doc.begin_content_item(0, "P").unwrap();
        let err = doc.begin_content_item(0, "Span").unwrap_err();
        assert!(err.to_string().contains("already open"));
    }

    #[test]
    fn end_tag_without_open_rejected() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        let err = doc.end_tag(0).unwrap_err();
        assert!(matches!(err, PdfError::InvalidStructure { .. }));
    }

    #[test]
    fn end_tag_wrong_page_rejected() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        doc.begin_tag(0, "P").unwrap();
        let err = doc.end_tag(1).unwrap_err();
        assert!(err.to_string().contains("belongs to page 0"));
    }

    #[test]
    fn finish_with_open_tag_rejected() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        doc.begin_tag(0, "P").unwrap();
        let err = doc.finish().unwrap_err();
        assert!(err.to_string().contains("never closed"));
    }

    #[test]
    fn finish_with_no_pages_rejected() {
        let doc = TaggedDocument::new("en-US").unwrap();
        let err = doc.finish().unwrap_err();
        assert!(err.to_string().contains("at least one page"));
    }

    #[test]
    fn add_page_after_object_ref_rejected() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        doc.begin_tag(0, "P").unwrap();
        doc.add_object_ref(0, 99).unwrap();
        let err = doc.add_page(595.0, 842.0).unwrap_err();
        assert!(err.to_string().contains("add all pages"));
    }

    #[test]
    fn add_object_ref_requires_open_tag() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        let err = doc.add_object_ref(0, 99).unwrap_err();
        assert!(matches!(err, PdfError::InvalidStructure { .. }));
    }

    #[test]
    fn round_trip_validates_pdfua_1_clean() {
        let bytes = finish_minimal();
        let doc = PdfDocument::parse(bytes).unwrap();
        let violations = validate_pdfua_1(&doc).unwrap();
        assert!(
            violations.is_empty(),
            "expected clean UA-1 validation, got: {:?}",
            violations
        );
    }

    #[test]
    fn round_trip_ua2_validates_clean() {
        let mut doc = TaggedDocument::new_ua2("en-US").unwrap();
        doc.set_title("UA2 Doc");
        doc.add_page(595.0, 842.0).unwrap();
        doc.page_mut(0).unwrap().add_font("F1", 0);
        doc.tagged_text(0, "H1", "F1", 18.0, 72.0, 720.0, "Title")
            .unwrap();
        let bytes = doc.finish().unwrap();
        let parsed = PdfDocument::parse(bytes).unwrap();
        let v = validate_pdfua_2(&parsed).unwrap();
        assert!(v.is_empty(), "UA-2 violations: {:?}", v);
    }

    #[test]
    fn round_trip_structure_tree_readable() {
        let bytes = finish_minimal();
        let doc = PdfDocument::parse(bytes).unwrap();
        let root_dict = doc
            .resolve(&doc.trailer.get("Root").unwrap().clone())
            .unwrap()
            .as_dict()
            .unwrap()
            .clone();
        let tree = parse_struct_tree(&doc, &root_dict)
            .unwrap()
            .expect("StructTreeRoot should exist");
        // Parser wraps the root element: tree = StructTreeRoot node whose
        // single child is the Document struct element.
        assert_eq!(tree.role, "Document");
        assert_eq!(tree.children.len(), 1);
        let doc_elem = &tree.children[0];
        assert_eq!(doc_elem.role, "Document");
        assert_eq!(doc_elem.children.len(), 2); // H1 + P
        assert_eq!(doc_elem.children[0].role, "H1");
        assert_eq!(doc_elem.children[1].role, "P");
        assert_eq!(doc_elem.children[0].mcids, vec![0]);
        assert_eq!(doc_elem.children[1].mcids, vec![1]);
    }

    #[test]
    fn round_trip_catalog_entries() {
        let bytes = finish_minimal();
        let doc = PdfDocument::parse(bytes).unwrap();
        let root = doc
            .resolve(&doc.trailer.get("Root").unwrap().clone())
            .unwrap()
            .as_dict()
            .unwrap()
            .clone();
        assert_eq!(
            root.get("Lang"),
            Some(&PdfObject::String(b"en-US".to_vec()))
        );
        match root.get("MarkInfo") {
            Some(PdfObject::Dictionary(mi)) => {
                assert_eq!(mi.get("Marked"), Some(&PdfObject::Boolean(true)));
            }
            other => panic!("expected /MarkInfo dict, got {:?}", other),
        }
        assert!(root.contains_key("StructTreeRoot"));
        assert!(root.contains_key("Metadata"));
        match root.get("ViewerPreferences") {
            Some(PdfObject::Dictionary(vp)) => {
                assert_eq!(vp.get("DisplayDocTitle"), Some(&PdfObject::Boolean(true)));
            }
            other => panic!("expected /ViewerPreferences, got {:?}", other),
        }
    }

    #[test]
    fn pages_have_struct_parents() {
        let bytes = finish_minimal();
        let doc = PdfDocument::parse(bytes).unwrap();
        let root = doc
            .resolve(&doc.trailer.get("Root").unwrap().clone())
            .unwrap()
            .as_dict()
            .unwrap()
            .clone();
        let pages_ref = match root.get("Pages").unwrap() {
            PdfObject::Reference(id, _) => PdfObject::Reference(*id, 0),
            _ => panic!("pages ref"),
        };
        let pages = doc.resolve(&pages_ref).unwrap().as_dict().unwrap().clone();
        let kids = match pages.get("Kids").unwrap() {
            PdfObject::Array(k) => k.clone(),
            _ => panic!("kids"),
        };
        let page = doc.resolve(&kids[0]).unwrap().as_dict().unwrap().clone();
        assert_eq!(page.get("StructParents"), Some(&PdfObject::Integer(0)));
        assert_eq!(
            page.get("Tabs"),
            Some(&PdfObject::Name("Structure".to_owned()))
        );
    }

    #[test]
    fn multi_page_mcids_are_page_local() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.set_title("Two pages");
        doc.add_page(595.0, 842.0).unwrap();
        doc.add_page(595.0, 842.0).unwrap();
        for p in 0..2 {
            doc.tagged_text(p, "P", "F1", 12.0, 72.0, 700.0, "x")
                .unwrap();
        }
        let bytes = doc.finish().unwrap();
        let parsed = PdfDocument::parse(bytes).unwrap();
        let root = parsed
            .resolve(&parsed.trailer.get("Root").unwrap().clone())
            .unwrap()
            .as_dict()
            .unwrap()
            .clone();
        let tree = parse_struct_tree(&parsed, &root).unwrap().unwrap();
        let doc_elem = &tree.children[0];
        let mut mcids = Vec::new();
        for child in &doc_elem.children {
            mcids.extend_from_slice(&child.mcids);
        }
        assert_eq!(mcids, vec![0, 0]);
        let v = validate_pdfua_1(&parsed).unwrap();
        assert!(v.is_empty(), "{:?}", v);
    }

    #[test]
    fn figure_without_alt_fails_validation() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.set_title("Fig");
        doc.add_page(595.0, 842.0).unwrap();
        doc.begin_tag(0, "Figure").unwrap();
        doc.begin_content_item(0, "Figure").unwrap();
        doc.page_mut(0)
            .unwrap()
            .content
            .rect(0.0, 0.0, 10.0, 10.0)
            .fill();
        doc.end_content_item(0).unwrap();
        doc.end_tag(0).unwrap();
        let bytes = doc.finish().unwrap();
        let parsed = PdfDocument::parse(bytes).unwrap();
        let v = validate_pdfua_1(&parsed).unwrap();
        assert!(v.iter().any(|x| x.rule == "7.4"), "{:?}", v);
    }

    #[test]
    fn figure_with_alt_passes() {
        let mut doc = TaggedDocument::new("en-US").unwrap();
        doc.set_title("Fig");
        doc.add_page(595.0, 842.0).unwrap();
        doc.tagged_text(0, "Figure", "F1", 12.0, 0.0, 0.0, "logo")
            .unwrap();
        // Attach /Alt after tagging (element stays addressable in the arena).
        let root = doc.tree.root();
        let fig = match doc.tree.elem(root).unwrap().children.last() {
            Some(StructChild::Element(e)) => *e,
            other => panic!("expected element child, got {:?}", other),
        };
        doc.tree.elem_mut(fig).unwrap().alt = Some("Company logo".to_owned());
        let bytes = doc.finish().unwrap();
        let parsed = PdfDocument::parse(bytes).unwrap();
        let v = validate_pdfua_1(&parsed).unwrap();
        assert!(
            !v.iter().any(|x| x.rule == "7.4"),
            "Figure /Alt not picked up: {:?}",
            v
        );
    }
}
