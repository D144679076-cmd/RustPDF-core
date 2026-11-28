# Recto (`rectopdf`)

Recto is a PDF SDK written in Rust and compiled to WebAssembly that lets apps view, search, edit, sign and redact PDFs — in the browser or natively.

[![License: ELv2](https://img.shields.io/badge/License-Elastic_v2-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://www.rust-lang.org)
[![WASM](https://img.shields.io/badge/target-wasm32-green.svg)](https://webassembly.org)

---

## What It Does

`rectopdf` is the pure-Rust engine behind Recto. It parses, renders, and edits PDF documents. It compiles to both native binaries and WebAssembly, making it suitable for server-side processing and browser-based editors alike.

---

## Features

| Feature | Description |
|---------|-------------|
| **Parsing** | Full PDF 1.0–2.0 object model, cross-reference tables, object streams |
| **Rendering** | Rasterize pages to RGBA via [tiny-skia](https://github.com/RazrFalcon/tiny-skia) |
| **Text Extraction** | Span-level extraction with positions, fonts, and encoding |
| **Text Editing** | In-place text modification with style preservation |
| **Encryption** | AES-256, RC4, PDF user/owner password support |
| **Forms** | AcroForm field reading and filling, FDF/XFDF import |
| **Signatures** | Digital signature verification (CMS/PKCS#7) |
| **Writing** | Incremental and full PDF serialization |
| **WASM Bridge** | First-class `wasm-bindgen` bindings for browser use |

---

## Architecture

```text
rectopdf/
├── parser/       # Tokenizer, object parser, xref, filters (Flate, LZW, DCT…)
├── document/     # Catalog, pages, metadata, outlines, name trees
├── content/      # Content stream interpreter (graphics state, text state)
├── fonts/        # TrueType, CFF, Type1, CID fonts, CMap, encoding
├── text/         # Text extraction, layout, search
├── render/       # Page rasterizer (tiny-skia), glyph cache, tile rendering
├── editor/       # Text edit engine, session management, write-back
├── writer/       # PDF serializer, font subsetting, stream compression
├── crypto/       # AES-256, RC4, key derivation
├── forms/        # AcroForm, FDF/XFDF, field appearance
├── signatures/   # CMS verifier, signer
├── wasm/         # wasm-bindgen FFI layer
└── license/      # License key validation, watermarking
```

---

## Quick Start

### Native (Rust)

Add to `Cargo.toml`:

```toml
[dependencies]
rectopdf = { version = "0.3", features = ["render", "writer", "search"] }
```

Parse a document and render page 0 to RGBA pixels:

```rust,no_run
use rectopdf::{render::render_page_rgba, PdfDocument};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let doc = PdfDocument::parse(std::fs::read("document.pdf")?)?;
    println!("{} pages", doc.page_count()?);

    // scale 1.0 = 72 DPI, 2.0 = 144 DPI
    let (width, height, rgba) = render_page_rgba(&doc, 0, 2.0)?;
    assert_eq!(rgba.len(), width as usize * height as usize * 4);
    Ok(())
}
```

Extract the text of page 0 and search the whole document:

```rust,no_run
use rectopdf::document::catalog::Catalog;
use rectopdf::document::page::Page;
use rectopdf::text::{search_document, TextExtractor};
use rectopdf::PdfDocument;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let doc = PdfDocument::parse(std::fs::read("document.pdf")?)?;

    let catalog = Catalog::from_document(&doc)?;
    let page = Page::from_dict(&doc, &catalog.get_page_dict(&doc, 0)?)?;
    for line in TextExtractor::extract_from_page(&doc, &page)?.into_lines() {
        println!("{}", line.text());
    }

    for hit in search_document(&doc, "invoice", false)? {
        println!("page {}: {} at {:?}", hit.page_index, hit.text, hit.bounds);
    }
    Ok(())
}
```

Rotate a page and save the change as an incremental update (editing needs a Pro
license; without one the call returns `PdfError::LicenseRequired`):

```rust,no_run
use rectopdf::editor::{page_editor::rotate_page, PdfEditor};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let original = std::fs::read("document.pdf")?;
    let mut editor = PdfEditor::open(original.clone())?;
    rotate_page(&mut editor, 0, 90)?;
    std::fs::write("rotated.pdf", editor.save_append(&original)?)?;
    Ok(())
}
```

### WebAssembly

Build with [wasm-pack](https://rustwasm.github.io/wasm-pack/):

```bash
wasm-pack build --target web --features wasm-render
```

Use in JavaScript/TypeScript:

```typescript
import init, { WasmDocument, WasmRenderer } from './pkg/rectopdf.js';

await init();

const bytes = new Uint8Array(await file.arrayBuffer());
const doc = WasmDocument.parse(bytes);

console.log(`Pages: ${doc.page_count()}`);

// Render page 0 at 144 DPI (scale 2.0) -> RGBA Uint8Array
const result = WasmRenderer.render_page(doc, 0, 2.0);
const pixels = result.rgba_bytes();
```

Most apps should use the npm packages (`@rectopdf/sdk`, `@rectopdf/editor`) instead of the raw bindings.

---

## Feature Flags

Enable only what you need — keeps binary size minimal, especially for WASM:

```toml
[dependencies]
rectopdf = { version = "0.3", features = ["render", "crypto", "forms"] }
```

| Flag | Enables | Adds |
|------|---------|------|
| *(none)* | Parse + text extraction | minimal |
| `render` | Page rasterization | tiny-skia, fontdue |
| `writer` | PDF serialization + editing | — |
| `crypto` | Encryption/decryption | AES, SHA, RSA crates |
| `forms` | AcroForm + FDF/XFDF | requires `writer` |
| `signatures` | Digital signature verify | x509-cert, rsa |
| `wasm` | wasm-bindgen FFI | wasm-bindgen, js-sys |
| `wasm-render` | WASM + render (full SDK) | all of the above |
| `wasm-viewer` | WASM read-only viewer | parse + render, no editor |

---

## Building

### Prerequisites

```bash
# Rust toolchain
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup target add wasm32-unknown-unknown

# wasm-pack (for WASM builds)
cargo install wasm-pack
```

### Native

```bash
cargo build --release
cargo test
```

### WASM

```bash
# Full SDK (render + edit)
wasm-pack build --target web --features wasm-render

# Read-only viewer (smaller)
wasm-pack build --target web --features wasm-viewer --out-dir pkg-viewer
```

### Verify WASM compatibility

```bash
cargo build --target wasm32-unknown-unknown --features wasm-render
```

---

## Development

### Code Rules

- All public functions return `Result<T, PdfError>` — no panics
- Every `unsafe` block requires a `// SAFETY:` comment
- No `println!` in library code — use `log::debug!` / `log::warn!`
- No file over 800 lines — split at 600
- Every parser function needs happy-path + error-path tests

### Run checks before committing

```bash
cargo fmt --check
cargo clippy -- -D warnings
cargo test
cargo build --target wasm32-unknown-unknown
```

### Commit style

```text
feat(parser): add object stream decoding
fix(render): correct glyph advance for CID fonts
```

Types: `feat`, `fix`, `refactor`, `test`, `docs`, `chore`

---

## Error Handling

All errors carry a byte offset for precise diagnostics:

```rust,ignore
pub enum PdfError {
    Parse { message: String, offset: usize },
    Encryption { message: String, offset: usize },
    Render { message: String, offset: usize },
    // …
}
```

---

## Integration Tests

Real PDF fixtures live in `tests/fixtures/`:

| File | Purpose |
|------|---------|
| `minimal.pdf` | Smallest valid PDF |
| `multipage.pdf` | Multi-page layout |
| `encrypted_aes256.pdf` | AES-256 encrypted |
| `form.pdf` | AcroForm fields |

Run:

```bash
cargo test --all-features
```

---

## License

Recto is licensed under the **Elastic License 2.0** (ELv2). You may use, copy, modify and distribute it, including inside commercial products. You may not:

1. offer it to others as a hosted or managed service that gives them a substantial set of its features;
2. move, change, disable or circumvent the license-key checks (for example, patch out the watermark or the tier checks);
3. remove or hide the licensing and copyright notices.

The `LICENSE` file is the binding text. Pro and Enterprise features need a license key: see [pricing](https://recto.lynx-lab.org/pricing) and the [licensing guide](https://recto.lynx-lab.org/docs/guide/licensing).

## Links

- Product site and docs: <https://recto.lynx-lab.org>
- Browser packages: [`@rectopdf/editor`](https://www.npmjs.com/package/@rectopdf/editor), [`@rectopdf/sdk`](https://www.npmjs.com/package/@rectopdf/sdk), [`@rectopdf/viewer`](https://www.npmjs.com/package/@rectopdf/viewer)
