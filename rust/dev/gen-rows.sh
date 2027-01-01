#!/usr/bin/env bash
# Regenerates rust/crates/ister-db/src/rows.rs from the migrated test database
# (rust/dev/test-services.sh must have started it).
set -euo pipefail
ENGINE="${CONTRACT_ENGINE:-$(command -v podman || command -v docker)}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
"$ENGINE" exec ister-rust-test-db psql -U ister -d ister_template -Atc \
  "select table_name, column_name, udt_name, is_nullable from information_schema.columns
   where table_schema = 'public' order by table_name, ordinal_position" \
  | python3 "$HERE/gen-rows.py" > "$HERE/../crates/ister-db/src/rows.rs"
