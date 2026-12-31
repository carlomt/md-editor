#!/bin/sh
# Builds "target/MD Editor.app".
# Usage: scripts/bundle.sh [--universal]   (Apple silicon and Intel)
set -eu
cd "$(dirname "$0")/.."

app="target/MD Editor.app"
export MACOSX_DEPLOYMENT_TARGET=12.0

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

if [ "${1:-}" = "--universal" ]; then
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    cargo build --release --locked --target aarch64-apple-darwin --target x86_64-apple-darwin
    lipo -create -output "$app/Contents/MacOS/md-editor" \
        target/aarch64-apple-darwin/release/md-editor \
        target/x86_64-apple-darwin/release/md-editor
else
    cargo build --release --locked
    cp target/release/md-editor "$app/Contents/MacOS/"
fi

cp resources/Info.plist "$app/Contents/"
cp resources/AppIcon.icns "$app/Contents/Resources/"
# An ad hoc signature is enough to run the app on the Mac that built it.
codesign --force --sign - "$app"
echo "Built $app"
