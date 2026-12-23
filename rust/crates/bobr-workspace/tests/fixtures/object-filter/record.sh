#!/bin/sh
# Records matches.tsv with the real DBSObjectFilter. SQLUtils is cut down to the two methods the
# filter uses for matching, taken from its source.
# Usage: record.sh <dbeaver-common directory>
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../../../../.." && pwd)
model=$repo/plugins/org.jkiss.dbeaver.model/src/org/jkiss/dbeaver/model
common=$(cd "$1" && pwd)/modules/org.jkiss.utils/src/main/java
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/org/jkiss/dbeaver/model/sql" "$work/org/jkiss/dbeaver/model/struct"
cp "$model/struct/DBSObjectFilter.java" "$work/org/jkiss/dbeaver/model/struct/"
{
    printf 'package org.jkiss.dbeaver.model.sql;\nimport org.jkiss.code.NotNull;\nimport org.jkiss.code.Nullable;\n'
    printf 'import org.jkiss.utils.CommonUtils;\nimport java.util.*;\npublic class SQLUtils {\n'
    for name in 'splitFilter(' 'isLikePattern(' 'makeLikePattern('; do
        awk -v name="$name" 'index($0, "public static") && index($0, name) { on = 1 }
            on { print } on && $0 == "    }" { exit }' "$model/sql/SQLUtils.java"
    done
    echo '}'
} > "$work/org/jkiss/dbeaver/model/sql/SQLUtils.java"
javac -encoding utf-8 -d "$work/out" -sourcepath "$work:$common" \
    "$here/Record.java" "$work/org/jkiss/dbeaver/model/struct/DBSObjectFilter.java"
java -Dstdout.encoding=UTF-8 -cp "$work/out" Record > "$here/matches.tsv"
