#!/usr/bin/env bash
# Checks that an image of the server runs read-only, without capabilities, as any uid with a new named volume, and
# serves its UI to a trusted reverse proxy only (here every request comes through Docker's bridge, from
# 172.16.0.0/12). No agent here: it says so and serves the UI anyway.
#
#   scripts/image-check.sh <image>
#
# Elsewhere requests may come from another address (rootless podman: the host's own): set SPINDLE_CHECK_TRUSTED.
set -euo pipefail

image=$1
trusted=${SPINDLE_CHECK_TRUSTED:-172.16.0.0/12}
name=spindle-check
trap 'docker rm -f "${name}" >/dev/null 2>&1 || true; docker volume rm "${name}" >/dev/null 2>&1 || true' EXIT
docker run -d --name "${name}" --read-only --cap-drop=ALL --security-opt no-new-privileges --user 12345:12345 \
  -v "${name}:/data" -e SPINDLE_TRUSTED_PROXIES="${trusted}" -e SPINDLE_USER_HEADER=Remote-User \
  -p 127.0.0.1:8080:8080 "${image}" >/dev/null
ok=
for _ in $(seq 20); do
  if docker exec "${name}" /spindle healthcheck; then ok=1 && break; fi
  sleep 0.5
done
ws() {
  curl -s -o /dev/null -w '%{http_code}' -m 3 "$@" -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
    -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' \
    http://127.0.0.1:8080/api/ws || true
}
page() { curl -s -o /dev/null -w '%{http_code}' -m 3 "$@" http://127.0.0.1:8080/ || true; }
if [[ -z ${ok} ]] || [[ $(page -H 'Remote-User: ci') != 200 ]] || [[ $(page) != 403 ]] \
  || [[ $(ws -H 'Remote-User: ci') != 101 ]] || [[ $(ws) != 403 ]]; then
  docker logs "${name}"
  echo "${image}: FAIL" >&2
  exit 1
fi
echo "${image}: ok ($(docker run --rm "${image}" --version))"
