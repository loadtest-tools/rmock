#!/usr/bin/env sh
# SPDX-License-Identifier: Apache-2.0
# Docker smoke test: build, run, health, non-root check.
# Exits 0 with a documented skip when Docker is unavailable.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

if ! command -v docker >/dev/null 2>&1; then
    echo "Docker is not available; docker smoke test skipped."
    exit 0
fi

IMAGE=rmock-rust:smoke
CONTAINER=rmock-smoke-$$
cleanup() {
    docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

docker build -t "$IMAGE" .
docker run -d --name "$CONTAINER" -p 18080:8080 "$IMAGE"

healthy=0
i=0
while [ "$i" -lt 30 ]; do
    sleep 1
    status=$(docker inspect --format '{{.State.Health.Status}}' "$CONTAINER" 2>/dev/null || true)
    if [ "$status" = "healthy" ]; then
        healthy=1
        break
    fi
    state=$(docker inspect --format '{{.State.Status}}' "$CONTAINER" 2>/dev/null || true)
    [ "$state" = "exited" ] && break
    i=$((i + 1))
done

if [ "$healthy" -ne 1 ]; then
    docker logs "$CONTAINER" || true
    echo "container did not become healthy" >&2
    exit 1
fi

uid=$(docker exec "$CONTAINER" id -u)
if [ "$uid" = "0" ]; then
    echo "container is running as root" >&2
    exit 1
fi

response=$(docker exec "$CONTAINER" wget -qO- http://127.0.0.1:8080/__admin/health)
case "$response" in
    *healthy*) ;;
    *) echo "unexpected health response: $response" >&2; exit 1 ;;
esac

echo "Docker smoke test passed (uid=$uid)"
