#!/bin/sh
# Build the double-click packages for Windows and macOS into dist/. Needs Go and Python 3.
set -e
cd "$(dirname "$0")/.."
rm -rf build && mkdir -p build dist
go run github.com/tc-hib/go-winres@v0.3.3 simply --arch amd64 --icon packaging/icon.png --manifest gui \
  --product-name "CX350 RCP" --file-description "CX350 RCP" --product-version 1.7 --file-version 1.7
GOOS=windows GOARCH=amd64 CGO_ENABLED=0 go build -trimpath -ldflags "-s -w -H windowsgui" -o "build/CX350 RCP.exe" .
rm -f rsrc_windows_*.syso
(cd remote && go run github.com/tc-hib/go-winres@v0.3.3 simply --arch amd64 --icon ../packaging/icon.png --manifest gui \
  --product-name "CX350 Remote" --file-description "CX350 Remote" --product-version 1.1 --file-version 1.1)
GOOS=windows GOARCH=amd64 CGO_ENABLED=0 go build -trimpath -ldflags "-s -w -H windowsgui" -o "build/CX350 Remote.exe" ./remote
rm -f remote/rsrc_windows_*.syso
for a in amd64 arm64; do GOOS=darwin GOARCH=$a CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" -o build/mac-$a .; done
python3 packaging/pack.py
rm -rf build
