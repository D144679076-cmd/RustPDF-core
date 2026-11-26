#!/usr/bin/env bash
set -euo pipefail

# Issue a license key with the keygen binary.
#
# The private key is read from --private-key-file <path> (pass it through "$@") or from
# PDF_CORE_LICENSE_PRIVATE_KEY (also loaded from ../.env if present). It is never compiled
# into the library. Examples:
#   scripts/generate-key.sh --private-key-file ~/release.key --tier pro --licensee "Acme" --domain app.acme.com
#   scripts/generate-key.sh --generate-keypair --out ~/release.key
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENV_FILE="$SCRIPT_DIR/../.env"
if [[ -f "$ENV_FILE" && -z "${PDF_CORE_LICENSE_PRIVATE_KEY:-}" ]]; then
  PDF_CORE_LICENSE_PRIVATE_KEY="$(grep -E '^PDF_CORE_LICENSE_PRIVATE_KEY=' "$ENV_FILE" | head -n1 | cut -d= -f2- || true)"
  export PDF_CORE_LICENSE_PRIVATE_KEY
fi

cd "$SCRIPT_DIR/.."
cargo run -q --features license-signing --bin keygen -- "$@"
