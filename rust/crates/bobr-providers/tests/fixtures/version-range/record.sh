#!/bin/sh
# Writes ranges.tsv from the real version range classes of the registry.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../../../.." && pwd)
out=$(mktemp -d)
javac -nowarn -d "$out" "$root"/plugins/org.jkiss.dbeaver.registry/src/org/jkiss/dbeaver/registry/maven/versioning/*.java "$here/Record.java"
java -cp "$out" Record > "$here/ranges.tsv"
rm -rf "$out"
