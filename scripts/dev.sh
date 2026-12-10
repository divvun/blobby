#!/usr/bin/env bash
# Runs blobby on this machine for trying it by hand: throwaway PostgreSQL and Azurite containers,
# and the server with a stand-in for GitHub (crates/blobby-server/examples/dev.rs). Everything is
# removed when it stops. Set BLOBBY_DEV_LISTEN (default 127.0.0.1:8080) or BLOBBY_DEV_LOGIN
# (default dev) to change the address or the user, and BLOBBY_DEV_ADMIN=1 to make that user an
# administrator, who may delete.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$(cd -- "${script_dir}/.." && pwd)"

postgres_image="${BLOBBY_POSTGRES_IMAGE:-postgres:19}"
azurite_image="${BLOBBY_AZURITE_IMAGE:-mcr.microsoft.com/azure-storage/azurite}"
run_id="$$-${RANDOM}"
postgres_container="blobby-dev-postgres-${run_id}"
azurite_container="blobby-dev-azurite-${run_id}"
listen="${BLOBBY_DEV_LISTEN:-127.0.0.1:8080}"
port="${listen##*:}"
started=()

cleanup() {
  local exit_status=$?
  trap - EXIT INT TERM
  for container in "${started[@]}"; do
    docker rm --force "$container" >/dev/null 2>&1 || true
  done
  exit "$exit_status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if ! command -v docker >/dev/null 2>&1; then
  echo "docker is required" >&2
  exit 1
fi

host_port() {
  docker inspect --format "{{(index (index .NetworkSettings.Ports \"$2\") 0).HostPort}}" "$1"
}

wait_for() {
  local what=$1
  shift
  for attempt in {1..60}; do
    if "$@" >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  echo "${what} did not become ready" >&2
  return 1
}

echo "Building the dev server"
cargo build --quiet -p blobby-server --example dev

echo "Starting PostgreSQL and Azurite"
docker run --detach --rm --name "$postgres_container" \
  --env POSTGRES_PASSWORD=postgres --publish 127.0.0.1::5432 "$postgres_image" >/dev/null
started+=("$postgres_container")
docker run --detach --rm --name "$azurite_container" --publish 127.0.0.1::10000 \
  "$azurite_image" azurite-blob --blobHost 0.0.0.0 --blobPort 10000 >/dev/null
started+=("$azurite_container")

wait_for PostgreSQL docker exec "$postgres_container" \
  pg_isready --host 127.0.0.1 --username postgres --dbname postgres
azurite_url="http://127.0.0.1:$(host_port "$azurite_container" 10000/tcp)/devstoreaccount1"
wait_for Azurite curl --silent --output /dev/null "${azurite_url}?comp=list"
docker exec --interactive "$postgres_container" \
  psql -X -q -v ON_ERROR_STOP=1 --username postgres --dbname postgres \
  < crates/blobby-server/resources/schema.sql

export DATABASE_URL="postgresql://postgres:postgres@127.0.0.1:$(host_port "$postgres_container" 5432/tcp)/postgres?sslmode=disable"
export AZURITE_BLOB_URL="$azurite_url"
export BLOBBY_DEV_LISTEN="$listen"

cat <<EOF

blobby is starting at http://localhost:${port}/
  Web viewer:  open http://localhost:${port}/ in Chrome or Firefox and sign in.
  CLI, in another terminal:
    cargo install --path crates/blobby-cli
    export BLOBBY_CONFIG_DIR="\$(mktemp -d)"
    blobby login --server http://localhost:${port}
    blobby upload sme <files or folders>
Stop with Ctrl-C; the containers and everything stored in them are removed.

EOF
cargo run --quiet -p blobby-server --example dev
