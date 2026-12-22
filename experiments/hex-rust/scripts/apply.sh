#!/bin/sh
# Connects the experiment to BinaryFormatterHex in this checkout, "apply.sh undo" disconnects it.
set -eu
cd "$(dirname "$0")/../../.."
java=experiments/hex-rust/java
target=plugins/org.jkiss.dbeaver.model/src/org/jkiss/dbeaver/model/impl/data/formatters
if [ "${1:-}" = undo ]; then
    git apply -R "$java/wire.patch"
    rm "$target/RustHexEncoder.java" "$target/HexEncoderMode.java"
else
    git apply "$java/wire.patch"
    cp "$java/RustHexEncoder.java" "$java/HexEncoderMode.java" "$target/"
fi
git status --short plugins
