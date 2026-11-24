//! PDF Font system.
//!
//! - [`encoding`] — standard PDF encodings and Adobe Glyph List
//! - [`standard`] — 14 standard PDF font metrics
//! - [`cmap`] — ToUnicode CMap and CID CMap parsing
//! - [`truetype`] — TrueType/OpenType font table parsing
//! - [`type1`] — Type1 font metric extraction
//! - [`cff`] — CFF (Compact Font Format) glyph width extraction
//! - [`font_resolver`] — bundled/registered font program lookup (`render` or `writer`)
//! - [`font_cache`] — font loading, caching, and Unicode resolution
//! - [`types`] — core font types (FontType, FontDescriptor, FontWidths)

pub mod cff;
pub mod cmap;
pub mod encoding;
pub mod font_cache;
/// Three-tier font-byte resolver (runtime registry, bundled Liberation/DejaVu,
/// optional directory). Shared by the renderer and the PDF/A font embedder, so
/// it is compiled for either the `render` or the `writer` feature.
#[cfg(any(feature = "render", feature = "writer"))]
pub mod font_resolver;
pub mod predefined;
/// Generated blob table — only embedded when the `cmaps` feature is on.
#[cfg(feature = "cmaps")]
mod predefined_registry;
pub mod standard;
pub mod truetype;
pub mod type1;
pub mod type3;
pub mod types;
