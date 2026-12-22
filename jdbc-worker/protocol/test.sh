#!/usr/bin/env bash
# Checks the channel in both languages: the shared corpus and two processes talking.
# Needs java and javac of the JDK, the Cargo of the workspace and dbeaver-common next to the repository.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
classes=$(mktemp -d)
trap 'rm -rf "$classes"' EXIT

package=org/jkiss/bobr/jdbc/protocol
# @NotNull and @Nullable, the only thing taken from outside
code="${DBEAVER_COMMON:-$here/../../../dbeaver-common}/modules/org.jkiss.utils/src/main/java/org/jkiss/code"
javac -Xlint:all -Werror -d "$classes" "$code/NotNull.java" "$code/Nullable.java" "$here"/src/$package/*.java "$here"/test/$package/*.java
java -cp "$classes" org.jkiss.bobr.jdbc.protocol.CorpusTest "$here/corpus.tsv"
cd "$here/../../rust"
BOBR_JDBC_PEER_CLASSES="$classes" cargo test --locked -p bobr-jdbc --test protocol --test peer -- --include-ignored
