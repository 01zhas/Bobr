#!/usr/bin/env bash
# Makes Bobr.app and a zip of it on macOS, for the processor of the machine. The application brings
# its own Java, the JDBC worker and the PostgreSQL driver. It is signed ad hoc only: Apple has not
# notarized it, see README.ru.md.
# Needs a built `cargo build --release` of rust/crates/bobr-ui, a JDK 21 or newer in JAVA_HOME and
# dbeaver-common next to the repository.
# Usage: package.sh <output directory>
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
out=$(mkdir -p "$1" && cd "$1" && pwd)
app=$out/Bobr.app
resources=$app/Contents/Resources
arch=$(uname -m)
commit=$(git -C "$root" rev-parse --short HEAD)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$resources/drivers" "$resources/licenses"
cp "$root/rust/crates/bobr-ui/target/release/bobr" "$app/Contents/MacOS/bobr"
cp "$root/rust/crates/bobr-ui/target/release/bobr-cli" "$app/Contents/MacOS/bobr-cli"

code="${DBEAVER_COMMON:-$root/../dbeaver-common}/modules/org.jkiss.utils/src/main/java/org/jkiss/code"
"$JAVA_HOME/bin/javac" --release 21 -d "$work/classes" "$code/NotNull.java" "$code/Nullable.java" \
    "$root"/jdbc-worker/protocol/src/org/jkiss/bobr/jdbc/protocol/*.java \
    "$root"/jdbc-worker/src/org/jkiss/bobr/jdbc/worker/*.java
"$JAVA_HOME/bin/jar" --create --file "$resources/jdbc-worker.jar" -C "$work/classes" .

driver=postgresql-42.7.15.jar
curl -fsSL --retry 3 -o "$resources/drivers/$driver" \
    "https://repo1.maven.org/maven2/org/postgresql/postgresql/42.7.15/$driver"
echo "9776fca62dfc84f312d5c1aff9791f6f3cf56d518a8eca4a3a8dca7a95ef8881  $resources/drivers/$driver" |
    shasum -a 256 -c -

# All of Java SE and the ciphers, because a driver added later may need any of it
"$JAVA_HOME/bin/jlink" --add-modules java.se,jdk.crypto.cryptoki,jdk.unsupported,jdk.charsets \
    --strip-debug --no-header-files --no-man-pages --output "$resources/jre"

cp "$root/LICENSE.md" "$resources/licenses/LICENSE-Apache-2.0.md"
unzip -p "$resources/drivers/$driver" META-INF/LICENSE >"$resources/licenses/postgresql-jdbc-LICENSE.txt"
(cd "$root/rust/crates/bobr-ui" &&
    cargo metadata --locked --format-version 1 --filter-platform "$(rustc -vV | sed -n 's/^host: //p')") |
    python3 -I -c '
import json, sys
data = json.load(sys.stdin)
linked = {node["id"] for node in data["resolve"]["nodes"]}
print("Third-party Rust crates linked into Bobr\n")
for p in sorted(data["packages"], key=lambda p: (p["name"], p["version"])):
    if p["id"] in linked and p["source"]:
        print(p["name"], p["version"], p["license"] or "see repository", p["repository"] or "", sep="  ")
' >"$resources/licenses/THIRD-PARTY-RUST.txt"

cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Bobr</string>
    <key>CFBundleIdentifier</key><string>app.bobr.client</string>
    <key>CFBundleExecutable</key><string>bobr</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>$commit</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"

mkdir "$work/bobr-demo"
cp -R "$app" "$work/bobr-demo/"
cp "$here/README.ru.md" "$work/bobr-demo/ПРОЧТИ.md"
# ditto keeps the signature and the executable bits
ditto -c -k --sequesterRsrc --keepParent "$work/bobr-demo" "$out/bobr-demo-macos-$arch-$commit.zip"
