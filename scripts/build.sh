#!/bin/sh
# scripts/release.sh in a container, for any computer with Docker.
set -eu
cd "$(dirname "$0")/.."
docker build -q -t secure-prompt-build - >/dev/null <<'E'
FROM debian:stable-slim
RUN apt-get update -qq && apt-get install -y -qq bubblewrap ca-certificates curl git libc6-dev procps python3 xz-utils zip >/dev/null && rm -rf /var/lib/apt/lists/*
E
docker volume create secure-prompt-build >/dev/null
docker run --rm -v secure-prompt-build:/cache secure-prompt-build chown "$(id -u):$(id -g)" /cache
# The sandbox tests build a sandbox in the container, which Docker normally forbids.
exec docker run --rm --init --security-opt seccomp=unconfined --security-opt apparmor=unconfined --security-opt systempaths=unconfined \
  -u "$(id -u):$(id -g)" -e HOME=/tmp -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/cache/target \
  -v secure-prompt-build:/cache -v "$PWD":/src -w /src secure-prompt-build sh scripts/release.sh "$@"
