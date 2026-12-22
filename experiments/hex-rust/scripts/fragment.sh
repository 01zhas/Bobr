#!/bin/sh
# Packs the release library into an OSGi fragment of org.jkiss.dbeaver.model. Usage: fragment.sh <output directory>
set -eu
out=$(mkdir -p "$1" && cd "$1" && pwd)
cd "$(dirname "$0")/../../../rust"
stage=$(mktemp -d)
trap 'rm -r "$stage"' EXIT
mkdir -p "$stage/native/linux-x86_64"
cp target/release/libbobr_ffi.so "$stage/native/linux-x86_64/"
cat > "$stage.mf" <<'MF'
Manifest-Version: 1.0
Bundle-ManifestVersion: 2
Bundle-Name: Bobr native library for Linux x86_64
Bundle-SymbolicName: org.jkiss.dbeaver.model.bobr.hex.linux.x86_64
Bundle-Version: 0.1.0
Bundle-Vendor: Bobr
Fragment-Host: org.jkiss.dbeaver.model
Eclipse-PlatformFilter: (& (osgi.os=linux) (osgi.arch=x86_64))
MF
jar --create --file "$out/org.jkiss.dbeaver.model.bobr.hex.linux.x86_64_0.1.0.jar" --manifest "$stage.mf" -C "$stage" native
rm "$stage.mf"
echo "$out/org.jkiss.dbeaver.model.bobr.hex.linux.x86_64_0.1.0.jar"
