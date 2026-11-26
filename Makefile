.PHONY: wasm wasm-no-render wasm-render-no-js wasm-viewer wasm-sdk wasm-sdk-no-js check-size measure-size check-license-artifact

# LICENSE_TEST=1 embeds the public TEST license key (dev/e2e builds only). Never set
# it for release artifacts: without it the committed release key is used.
LIC_FEAT := $(if $(LICENSE_TEST),$(shell echo ,license-test-key),)

WASM_PACK := $(shell which wasm-pack 2>/dev/null || echo ~/.cargo/bin/wasm-pack)

# Opt-in size-optimised build (make wasm-viewer WASM_SMALL=1). NOT the default and not
# what the published sizes use: opt-level=z + LTO shrinks the viewer wasm a further
# ~11% raw / ~4% brotli but renders ~65% slower (measured 2026-11-26, see
# .doc/wasm-bundle-size-2026-11-26.md). Env-scoped, so native builds are unaffected.
ifdef WASM_SMALL
export CARGO_PROFILE_RELEASE_OPT_LEVEL := z
export CARGO_PROFILE_RELEASE_LTO := true
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS := 1
endif

# ── Development builds (web-editor) ──────────────────────────────────────────

wasm:
	$(WASM_PACK) build --target web -d ../web-editor/src/pkg \
	  -- --features wasm-render$(LIC_FEAT) --no-default-features

# Web-editor build WITHOUT the JS-actions engine (no QuickJS C layer) —
# links on wasm32-unknown-unknown and is ~0.8 MB smaller raw. Preferred for e2e.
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
# Measured (raw / gzip -9 / brotli q11) against the budgets in
# scripts/wasm-size-budget.json (= measured size +5%). Uses node's built-in zlib, so
# no `brotli` binary is needed. SIZE_BUILDS selects which builds must exist
# (default: the two publish artifacts; add sdk-no-js after `make wasm-sdk-no-js`).
SIZE_BUILDS ?= viewer,sdk

check-size:
	node scripts/wasm-size.mjs --check --only=$(SIZE_BUILDS)

# Report-only: measure every build that exists, no budget enforcement.
measure-size:
	node scripts/wasm-size.mjs

# G7: assert the built WASM embeds only the license PUBLIC key (and that the crate
# package ships no private key). Run after `make wasm-sdk-no-js`.
check-license-artifact:
	node scripts/check-license-artifact.mjs pkg/pdf_core_bg.wasm $(if $(LICENSE_TEST),--test-build,--release --allow-placeholder) --package-list
