#!/bin/sh
# Build thumbd as one static Linux binary (musl), so it runs on the file
# server whatever its glibc. Needs Docker; the result is
# target/musl/x86_64-unknown-linux-musl/release/thumbd.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/musl .cargo-docker
docker run --rm \
  --user "$(id -u):$(id -g)" \
  -v "$PWD:/src" -w /src \
  -e CARGO_HOME=/src/.cargo-docker \
  -e CARGO_TARGET_DIR=/src/target/musl \
  rust:1.93-alpine \
  sh -c 'cargo build --release --locked -p thumbd --target x86_64-unknown-linux-musl'
bin=target/musl/x86_64-unknown-linux-musl/release/thumbd
ls -l "$bin"
file "$bin" 2>/dev/null || true
