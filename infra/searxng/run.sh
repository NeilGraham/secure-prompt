#!/bin/sh
# (Re)create the search container: run.sh <tailnet address of this machine>
# The secret is generated once and kept in secrets/ (git-ignored).
set -eu
ADDR=${1:?usage: run.sh TAILNET_ADDRESS}
cd "$(dirname "$0")/../.."
mkdir -p secrets
[ -s secrets/searxng.env ] || (umask 077; echo "SEARXNG_SECRET=$(openssl rand -hex 32)" > secrets/searxng.env)
docker rm -f fleet-search >/dev/null 2>&1 || true
docker run -d --name fleet-search --restart always --network host --memory 512m --log-driver none \
  --env-file secrets/searxng.env -e GRANIAN_HOST="$ADDR" -e GRANIAN_PORT=8899 -e SEARXNG_BIND_ADDRESS="$ADDR" -e SEARXNG_PORT=8899 \
  -v "$PWD/infra/searxng/settings.yml:/etc/searxng/settings.yml:ro" searxng/searxng:latest
