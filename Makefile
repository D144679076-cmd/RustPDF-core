.PHONY: wasm wasm-no-render wasm-render-no-js wasm-viewer wasm-sdk wasm-sdk-no-js check-size check-license-artifact

# LICENSE_TEST=1 embeds the public TEST license key (dev/e2e builds only). Never set
# it for release artifacts: without it the committed release key is used.
LIC_FEAT := $(if $(LICENSE_TEST),$(shell echo ,license-test-key),)

WASM_PACK := $(shell which wasm-pack 2>/dev/null || echo ~/.cargo/bin/wasm-pack)

# ── Development builds (web-editor) ──────────────────────────────────────────

wasm:
	$(WASM_PACK) build --target web -d ../web-editor/src/pkg \
	  -- --features wasm-render$(LIC_FEAT) --no-default-features

# Web-editor build WITHOUT the JS-actions engine (no QuickJS C layer) —
# links on wasm32-unknown-unknown and is ~1 MB smaller. Preferred for e2e.
wasm-render-no-js:
	$(WASM_PACK) build --target web -d ../web-editor/src/pkg \
	  -- --features wasm-render-no-js$(LIC_FEAT) --no-default-features

wasm-no-render:
	$(WASM_PACK) build --target web -d ../web-editor/src/pkg \
	  -- --features wasm$(LIC_FEAT) --no-default-features

# ── Publishable package builds ────────────────────────────────────────────────

# Read-only viewer build → packages/viewer/pkg/
wasm-viewer:
	$(WASM_PACK) build --target web \
	  --out-dir ../packages/viewer/pkg \
	  --out-name pdf_core_viewer \
	  -- --features wasm-viewer --no-default-features
	@# wasm-pack writes pkg/.gitignore ("*"), which makes `npm pack` skip the output.
	@# Git-ignoring is handled by packages/viewer/.gitignore instead.
	@rm -f ../packages/viewer/pkg/.gitignore

# Full SDK build → packages/sdk/pkg/
wasm-sdk:
	$(WASM_PACK) build --target web \
	  --out-dir ../packages/sdk/pkg \
	  --out-name pdf_core \
	  -- --features wasm-render$(LIC_FEAT) --no-default-features

# SDK type/build dependency (no JS engine, links on wasm32-unknown-unknown)
# → pdf-editor-rust-core/pkg/ (referenced by packages/sdk via file:).
wasm-sdk-no-js:
	$(WASM_PACK) build --target web -d pkg \
	  -- --features wasm-render-no-js$(LIC_FEAT) --no-default-features

# ── Size verification ─────────────────────────────────────────────────────────
# Brotli targets: viewer < 500 KB compressed, sdk < 1.2 MB compressed.

check-size:
	@echo "=== viewer ==="
	@ls -lh ../packages/viewer/pkg/*.wasm
	@echo "=== sdk ==="
	@ls -lh ../packages/sdk/pkg/*.wasm
	@command -v brotli >/dev/null 2>&1 && { \
	  echo "--- brotli compressed sizes ---"; \
	  brotli --quality=11 ../packages/viewer/pkg/pdf_core_viewer_bg.wasm -c | wc -c; \
	  brotli --quality=11 ../packages/sdk/pkg/pdf_core_bg.wasm -c | wc -c; \
	} || echo "(brotli not installed — skipping compressed size check)"

# G7: assert the built WASM embeds only the license PUBLIC key (and that the crate
# package ships no private key). Run after `make wasm-sdk-no-js`.
check-license-artifact:
	node scripts/check-license-artifact.mjs pkg/pdf_core_bg.wasm $(if $(LICENSE_TEST),--test-build,--release --allow-placeholder) --package-list
