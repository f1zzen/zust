#!/usr/bin/env bash
# mihomo для WARP из исходников, без zerotier, easytier, tailscale и gvisor (свой TUN не нужен).
#   GOOS=windows GOARCH=amd64 v3/packaging/mihomo.sh <файл>
set -euo pipefail
VERSION=v1.19.34
# realpath -m на macOS нет
mkdir -p "$(dirname "$1")"
out="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
src=$(mktemp -d)
git -c advice.detachedHead=false clone -q --depth 1 --branch "$VERSION" https://github.com/MetaCubeX/mihomo.git "$src"
cd "$src"
CGO_ENABLED=0 go build -trimpath \
  -tags "no_zerotier,no_easytier,no_tailscale" \
  -ldflags "-s -w -X github.com/metacubex/mihomo/constant.Version=$VERSION-zust" \
  -o "$out" .
rm -rf "$src"
