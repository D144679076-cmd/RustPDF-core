//! XMP metadata builder for PDF/A conformance declarations.

/// Build a minimal XMP metadata XML string for PDF/A conformance.
///
/// `title` and `author` are optional document metadata fields.
/// `part` is the PDF/A part number (1, 2, or 3).
/// `conformance` is the conformance level ('B' for basic, 'U' for unicode).
pub fn build_pdfa_xmp(
    title: Option<&str>,
    author: Option<&str>,
    part: u8,
    conformance: char,
) -> String {
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:dc="http://purl.org/dc/elements/1.1/"
        xmlns:pdf="http://ns.adobe.com/pdf/1.3/"
        xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/">
      <dc:title><rdf:Alt><rdf:li xml:lang="x-default">{}</rdf:li></rdf:Alt></dc:title>
      <dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>
      <pdfaid:part>{}</pdfaid:part>
      <pdfaid:conformance>{}</pdfaid:conformance>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        title.unwrap_or(""),
        author.unwrap_or(""),
        part,
        conformance
    )
}

/// Build a PDF/UA conformance XMP metadata string (ISO 14289).
///
/// `title` (dc:title) is required by PDF/UA-1 §7.3 — callers should always
/// pass it; `author` feeds dc:creator. `rev` is the pdfuaid revision:
/// `2014` for UA-1, `2020` for UA-2 (both declare `pdfuaid:part=1`).
pub fn build_pdfua_xmp(title: Option<&str>, author: Option<&str>, rev: u16) -> String {
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:dc="http://purl.org/dc/elements/1.1/"
        xmlns:pdf="http://ns.adobe.com/pdf/1.3/"
        xmlns:pdfuaid="http://www.aiim.org/pdfua/ns/id/">
      <dc:title><rdf:Alt><rdf:li xml:lang="x-default">{}</rdf:li></rdf:Alt></dc:title>
      <dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>
      <pdfuaid:part>1</pdfuaid:part>
      <pdfuaid:rev>{}</pdfuaid:rev>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        title.unwrap_or(""),
        author.unwrap_or(""),
        rev
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xmp_contains_pdfa_tags() {
        let xmp = build_pdfa_xmp(Some("Test"), Some("Author"), 1, 'B');
        assert!(xmp.contains("<pdfaid:part>1</pdfaid:part>"));
        assert!(xmp.contains("<pdfaid:conformance>B</pdfaid:conformance>"));
        assert!(xmp.contains("Test"));
        assert!(xmp.contains("Author"));
    }

    #[test]
    fn xmp_handles_none_fields() {
        let xmp = build_pdfa_xmp(None, None, 2, 'B');
        assert!(xmp.contains("<pdfaid:part>2</pdfaid:part>"));
        assert!(xmp.contains("x-default\">"));
    }

    #[test]
    fn pdfua_xmp_declares_part_and_rev() {
        let xmp = build_pdfua_xmp(Some("T"), Some("A"), 2014);
        assert!(xmp.contains("<pdfuaid:part>1</pdfuaid:part>"));
        assert!(xmp.contains("<pdfuaid:rev>2014</pdfuaid:rev>"));
        assert!(xmp.contains("pdfua/ns/id"));
        assert!(xmp.contains("T"));
        assert!(xmp.contains("A"));
    }

    #[test]
    fn pdfua2_xmp_uses_2020_rev() {
        let xmp = build_pdfua_xmp(None, None, 2020);
        assert!(xmp.contains("<pdfuaid:rev>2020</pdfuaid:rev>"));
    }
}
