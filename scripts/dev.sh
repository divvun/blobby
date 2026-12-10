#!/usr/bin/env bash
# Runs blobby on this machine for trying it by hand: throwaway PostgreSQL and Azurite containers,
# and the server with a stand-in for GitHub (crates/blobby-server/examples/dev.rs). Everything is
# removed when it stops. The server listens on a free port unless BLOBBY_DEV_LISTEN names an
# address, and prints how to reach it. Set BLOBBY_DEV_LOGIN (default dev) to change the user, and
# BLOBBY_DEV_ADMIN=1 to make that user an administrator, who may delete.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$(cd -- "${script_dir}/.." && pwd)"

postgres_image="${BLOBBY_POSTGRES_IMAGE:-postgres:19}"
azurite_image="${BLOBBY_AZURITE_IMAGE:-mcr.microsoft.com/azure-storage/azurite}"
run_id="$$-${RANDOM}"
postgres_container="blobby-dev-postgres-${run_id}"
azurite_container="blobby-dev-azurite-${run_id}"
started=()

cleanup() {
  local exit_status=$?
  trap - EXIT INT TERM
  if ((${#started[@]})); then
    docker rm --force "${started[@]}" >/dev/null 2>&1 || true
  fi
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
cargo run --quiet -p blobby-server --example dev
