#!/bin/sh
# Records order.tsv with the real ComparableVersion.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
source=$here/../../../../../../plugins/org.jkiss.dbeaver.registry/src/org/jkiss/dbeaver/registry/maven/versioning
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
javac -encoding utf-8 -d "$work" "$source/ComparableVersion.java" "$here/Record.java"
java -cp "$work" org.jkiss.dbeaver.registry.maven.versioning.Record > "$here/order.tsv"
