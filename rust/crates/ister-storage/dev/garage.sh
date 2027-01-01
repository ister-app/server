#!/usr/bin/env bash
# Starts a single-node Garage (S3-compatible) for the integration test of the S3 object store
# and prints the environment to run it with:
#
#   eval "$(rust/crates/ister-storage/dev/garage.sh)" && (cd rust && cargo test -p ister-storage)
#
# Garage has no "root user": after start the node gets a layout role and a fixed access key is
# imported that may create buckets, so the test creates its bucket over S3 exactly as it would
# against any other server. `garage.sh down` removes the container again.
set -euo pipefail

ENGINE="${CONTRACT_ENGINE:-$(command -v podman || command -v docker)}"
NAME=ister-rust-test-garage
PORT="${ISTER_TEST_S3_PORT:-33900}"
ACCESS_KEY=GK00000000000000000000000a
SECRET_KEY=000000000000000000000000000000000000000000000000000000000000000a

if [ "${1:-up}" = down ]; then
  "$ENGINE" rm -f "$NAME" >/dev/null 2>&1 || true
  exit 0
fi

running() { [ "$("$ENGINE" inspect -f '{{.State.Running}}' "$1" 2>/dev/null)" = true ]; }
garage() { "$ENGINE" exec "$NAME" /garage "$@"; }

if ! running "$NAME"; then
  "$ENGINE" rm -f "$NAME" >/dev/null 2>&1 || true
  # Mounted, so it has to outlive this script; the image has no /etc to copy it into.
  CONFIG="${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}/$NAME.toml"
  cat > "$CONFIG" <<'TOML'
metadata_dir = "/var/lib/garage/meta"
data_dir = "/var/lib/garage/data"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "[::]:3901"
rpc_public_addr = "127.0.0.1:3901"
rpc_secret = "0000000000000000000000000000000000000000000000000000000000000000"

[s3_api]
s3_region = "us-east-1"
api_bind_addr = "[::]:3900"
root_domain = ".s3.garage.localhost"
TOML
  chmod 644 "$CONFIG"
  "$ENGINE" run -d --name "$NAME" -p "127.0.0.1:$PORT:3900" -v "$CONFIG:/etc/garage.toml:ro,Z" \
    docker.io/dxflrs/garage:v2.6.0 >/dev/null
  for _ in $(seq 120); do
    garage status >/dev/null 2>&1 && break
    sleep 0.5
  done
  NODE_ID="$(garage node id -q | cut -d@ -f1)"
  garage layout assign -z dc1 -c 1G "$NODE_ID" >&2
  garage layout apply --version 1 >&2
  garage key import --yes -n ister-test "$ACCESS_KEY" "$SECRET_KEY" >&2
  garage key allow --create-bucket "$ACCESS_KEY" >&2
fi

echo "export ISTER_TEST_S3_ENDPOINT='http://127.0.0.1:$PORT'"
echo "export ISTER_TEST_S3_ACCESS_KEY='$ACCESS_KEY'"
echo "export ISTER_TEST_S3_SECRET_KEY='$SECRET_KEY'"
