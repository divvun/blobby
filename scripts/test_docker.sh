#!/usr/bin/env bash
# Runs the workspace's integration tests, the ones marked #[ignore], against throwaway PostgreSQL
# and Azurite containers on random loopback ports, and removes both containers however it ends.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$(cd -- "${script_dir}/.." && pwd)"

postgres_image="${BLOBBY_POSTGRES_IMAGE:-postgres:19}"
azurite_image="${BLOBBY_AZURITE_IMAGE:-mcr.microsoft.com/azure-storage/azurite}"
run_id="${PPID}-$$-${RANDOM}"
postgres_container="blobby-postgres-test-${run_id}"
azurite_container="blobby-azurite-test-${run_id}"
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
  echo "docker is required to run the integration tests" >&2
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

echo "Starting PostgreSQL from ${postgres_image}"
docker run --detach --rm --name "$postgres_container" \
  --env POSTGRES_PASSWORD=postgres --publish 127.0.0.1::5432 "$postgres_image" >/dev/null
started+=("$postgres_container")

echo "Starting Azurite from ${azurite_image}"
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

export TEST_DATABASE_URL="postgresql://postgres:postgres@127.0.0.1:$(host_port "$postgres_container" 5432/tcp)/postgres"
export AZURITE_BLOB_URL="$azurite_url"

cargo test --locked --workspace --all-features -- --ignored

echo "All Docker-backed integration tests passed"
