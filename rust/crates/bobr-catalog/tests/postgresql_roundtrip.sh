#!/bin/sh
# Applies the generated script to a real PostgreSQL and checks that nothing differs afterwards.
# Usage: postgresql_roundtrip.sh, as a user that may run initdb. PGBIN names the server's bin dir.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
crate=$(dirname "$here")
bin=${PGBIN:-/usr/lib/postgresql/16/bin}
diff_tool=${SCHEMA_DIFF:-$crate/../../target/release/examples/schema_diff}
work=$(mktemp -d)
trap '"$bin/pg_ctl" -D "$work/data" -m immediate stop > /dev/null 2>&1 || true; rm -rf "$work"' EXIT
"$bin/initdb" -D "$work/data" -A trust > /dev/null 2>&1
"$bin/pg_ctl" -D "$work/data" -l "$work/log" -o "-k $work -c listen_addresses=" -w start > /dev/null
export PGHOST="$work" PGDATABASE=postgres
run() { db=$1; shift; "$bin/psql" -X -q -v ON_ERROR_STOP=1 -d "$db" "$@"; }
snapshot() { run "$1" -At -R "$(printf '\036')" -f "$crate/src/postgresql_snapshot.sql" > "$work/$1.snapshot"; }

run postgres -c 'CREATE ROLE reader'
for case in source target empty; do
    run postgres -c "CREATE DATABASE $case"
    [ $case = empty ] || run $case -f "$here/fixtures/compare_$case.sql"
done

# Both ways between two different schemas, then from nothing and to nothing
for pair in source:target target:source source:empty empty:source; do
    from=${pair%:*}
    to=${pair#*:}
    run postgres -c "CREATE DATABASE applied TEMPLATE $to"
    snapshot "$from"
    snapshot applied
    "$diff_tool" "$work/$from.snapshot" "$work/applied.snapshot" > "$work/script.sql"
    cp "$work/script.sql" "$work/$from-$to.sql"
    run applied -f "$work/script.sql" > /dev/null || { cat "$work/script.sql"; exit 1; }
    snapshot applied
    left=$("$diff_tool" "$work/$from.snapshot" "$work/applied.snapshot")
    if [ "$left" != "-- no differences" ]; then
        echo "$pair: differences are left"; echo "$left"; exit 1
    fi
    echo "$pair: $(grep -c ';$' "$work/$from-$to.sql") statements, no differences left"
    run postgres -c 'DROP DATABASE applied'
done
[ -z "${KEEP:-}" ] || cp "$work"/*.sql "$KEEP"
