# Bundled fonts

Fonts compiled into the crate via `include_bytes!` (see `src/fonts/font_resolver.rs`).
Liberation and DejaVu are embedded as **brotli bundles** (`bundles/liberation.br` with all 12 Liberation faces in one stream, `bundles/dejavu-sans.br`; generated
from the `.ttf` files by `scripts/compress-fonts.mjs`, inflated lazily on first use; a unit test
asserts every bundled face equals its `.ttf`). The raw `.ttf` files stay in the repository as the
licensed source and are not shipped in the published crate.
All are redistributable; each family ships with its license text.

| Directory | Font | Version | License |
|-----------|------|---------|---------|
| `liberation/` | Liberation Sans / Serif / Mono (Regular, Bold, Italic, BoldItalic) | 2.1.5 | SIL OFL 1.1 (`LICENSE`) |
| `dejavu/` | DejaVu Sans | 2.37 | Bitstream Vera license + public-domain changes (`LICENSE`) |
| `noto/` | Noto Naskh Arabic Regular (used by unit tests only) | 1.07 | SIL OFL 1.1 (`LICENSE_OFL.txt`) |
