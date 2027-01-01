#!/usr/bin/env bash
# Starts what the Rust integration tests need — PostgreSQL with the server's schema and RabbitMQ —
# and prints the environment to run them with:
#
#   eval "$(rust/dev/test-services.sh)" && (cd rust && cargo test)
#
# The schema is that of the Flyway migrations, applied one file per transaction as Flyway does.
# `rust/dev/test-services.sh down` removes the containers again.
set -euo pipefail

ENGINE="${CONTRACT_ENGINE:-$(command -v podman || command -v docker)}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DB=ister-rust-test-db
MQ=ister-rust-test-mq
DB_PORT="${ISTER_TEST_DB_PORT:-35432}"
MQ_PORT="${ISTER_TEST_MQ_PORT:-35672}"

if [ "${1:-up}" = down ]; then
  "$ENGINE" rm -f "$DB" "$MQ" >/dev/null 2>&1 || true
  exit 0
fi

running() { [ "$("$ENGINE" inspect -f '{{.State.Running}}' "$1" 2>/dev/null)" = true ]; }

if ! running "$MQ"; then
  "$ENGINE" rm -f "$MQ" >/dev/null 2>&1 || true
  "$ENGINE" run -d --name "$MQ" -p "127.0.0.1:$MQ_PORT:5672" \
    -e RABBITMQ_DEFAULT_USER=user -e RABBITMQ_DEFAULT_PASS=password \
    docker.io/library/rabbitmq:4-alpine >/dev/null
fi

if ! running "$DB"; then
  "$ENGINE" rm -f "$DB" >/dev/null 2>&1 || true
  "$ENGINE" run -d --name "$DB" -p "127.0.0.1:$DB_PORT:5432" \
    -e POSTGRES_USER=ister -e POSTGRES_PASSWORD=ister -e POSTGRES_DB=ister \
    docker.io/library/postgres:19-alpine -c max_connections=300 >/dev/null
  for _ in $(seq 60); do
    "$ENGINE" exec "$DB" psql -U ister -d ister -Atc 'select 1' >/dev/null 2>&1 && break
    sleep 0.5
  done
  # The template every test database is a copy of.
  "$ENGINE" exec "$DB" psql -q -U ister -d ister -c 'create database ister_template' >&2
  for file in $(ls "$ROOT"/database/src/main/resources/db/migration/V*.sql | sort -V); do
    "$ENGINE" exec -i "$DB" psql -q -1 -v ON_ERROR_STOP=1 -U ister -d ister_template < "$file" >/dev/null \
      || { echo "migration failed: $file" >&2; exit 1; }
  done
fi

for _ in $(seq 120); do
  "$ENGINE" exec "$MQ" rabbitmq-diagnostics -q check_port_connectivity >/dev/null 2>&1 && break
  sleep 0.5
done

echo "export ISTER_TEST_AMQP='amqp://user:password@127.0.0.1:$MQ_PORT/%2F'"
echo "export ISTER_TEST_DATABASE='postgres://ister:ister@127.0.0.1:$DB_PORT'"
