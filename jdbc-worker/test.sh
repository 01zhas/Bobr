#!/usr/bin/env bash
# Checks the worker with real drivers, driven by the Rust supervisor.
# Needs java and javac of the JDK, the Cargo of the workspace, curl and dbeaver-common next to the
# repository. The drivers are downloaded from Maven Central into BOBR_DRIVER_CACHE.
# With BOBR_JDBC_PG_URL and BOBR_JDBC_PG_USER it checks a local PostgreSQL too.
set -euo pipefail
shopt -s inherit_errexit

here=$(cd "$(dirname "$0")" && pwd)
classes=$(mktemp -d)
trap 'rm -rf "$classes"' EXIT
cache=${BOBR_DRIVER_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/bobr-drivers}
mkdir -p "$cache"

# path under Maven Central, SHA-256
driver() {
    local jar=$cache/${1##*/}
    if [ ! -f "$jar" ]; then
        # Central answers 429 to busy CI runners; the hash below holds for the mirror too
        curl -fsSL --retry 3 -o "$jar.part" "${BOBR_MAVEN_URL:-https://repo1.maven.org/maven2}/$1" ||
            curl -fsSL --retry 3 -o "$jar.part" "https://maven-central.storage-download.googleapis.com/maven2/$1"
        mv "$jar.part" "$jar"
    fi
    echo "$2  $jar" | sha256sum -c --quiet - >&2
    echo "$jar"
}

code="${DBEAVER_COMMON:-$here/../../dbeaver-common}/modules/org.jkiss.utils/src/main/java/org/jkiss/code"
javac -Xlint:all -Werror -d "$classes" "$code/NotNull.java" "$code/Nullable.java" \
    "$here"/protocol/src/org/jkiss/bobr/jdbc/protocol/*.java "$here"/src/org/jkiss/bobr/jdbc/worker/*.java

BOBR_JDBC_SQLITE_JAR=$(driver org/xerial/sqlite-jdbc/3.50.3.0/sqlite-jdbc-3.50.3.0.jar \
    a3f53a2aa15ae9425a9e793bbe9c8e5288febeb4b65ef5c1a4e80d4c2045cf08)
BOBR_JDBC_PG_JAR=$(driver org/postgresql/postgresql/42.7.7/postgresql-42.7.7.jar \
    157963d60ae66d607e09466e8c0cdf8087e9cb20d0159899ffca96bca2528460)
export BOBR_JDBC_SQLITE_JAR BOBR_JDBC_PG_JAR
cd "$here/../rust"
BOBR_JDBC_WORKER_CLASSES="$classes" cargo test --locked -p bobr-jdbc --test worker --test script -- --include-ignored
BOBR_JDBC_WORKER_CLASSES="$classes" cargo test --locked -p bobr-providers --test live --test pg_live -- --include-ignored
BOBR_JDBC_WORKER_CLASSES="$classes" cargo test --locked -p bobr-transfer --test database -- --include-ignored
