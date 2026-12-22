#!/bin/sh
# Checks library loading and failures, each case in its own JVM. Usage: check-modes.sh <plugins directory of a patched product>
set -u
plugins=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
cp="$plugins/*"
javac -cp "$cp" -d "$work/classes" bench/HexCheck.java || exit 1
stub() { mkdir -p "$work/$1"; printf '%s\n' "$2" | cc -shared -fPIC -x c -o "$work/$1/libbobr_hex.so" -; }
version='unsigned bobr_hex_abi_version(void){return 1;}'
stub abi 'unsigned bobr_hex_abi_version(void){return 2;}'
stub nosymbol "$version"
stub wrong "$version int bobr_hex_encode_upper(void*s,long n,char*d,long m){return 0;}"
stub code "$version int bobr_hex_encode_upper(void*s,long n,char*d,long m){return 3;}"
stub abort "#include <stdlib.h>
$version int bobr_hex_encode_upper(void*s,long n,char*d,long m){abort();}"
mkdir "$work/garbage" "$work/empty"; echo text > "$work/garbage/libbobr_hex.so"
release=$PWD/crate/target/release
failed=0
# expect <name> <pattern in output> <java options...>
expect() {
    name=$1; pattern=$2; shift 2
    (cd "$work" && java -XX:-CreateCoredumpOnCrash "$@" -cp "$work/classes:$cp" HexCheck) > "$work/out" 2>&1
    code=$?
    echo "exit=$code" >> "$work/out"
    if grep -q "$pattern" "$work/out"; then echo "ok   $name (exit $code)"; else echo "FAIL $name (exit $code)"; head -5 "$work/out"; failed=1; fi
}
error='Rust hex encoder is not available'
expect 'java: library is not looked for' 'HEX=0AFF' -Dbobr.native.dir="$work/abort"
expect 'rust: works' 'HEX=0AFF' -Dbobr.hex.mode=rust -Dbobr.native.dir="$release"
expect 'auto: works' 'HEX=0AFF' -Dbobr.hex.mode=auto -Dbobr.native.dir="$release"
expect 'unknown mode is an error' 'No enum constant' -Dbobr.hex.mode=rusty
for case in empty garbage abi nosymbol wrong code; do
    expect "rust: $case fails" "$error" -Dbobr.hex.mode=rust -Dbobr.native.dir="$work/$case"
    expect "auto: $case uses Java" 'HEX=0AFF' -Dbobr.hex.mode=auto -Dbobr.native.dir="$work/$case"
done
expect 'rust: no library in the bundle fails' "$error" -Dbobr.hex.mode=rust
expect 'rust: native access denied fails' "$error" -Dbobr.hex.mode=rust -Dbobr.native.dir="$release" --illegal-native-access=deny
expect 'auto: native access denied uses Java' 'HEX=0AFF' -Dbobr.hex.mode=auto -Dbobr.native.dir="$release" --illegal-native-access=deny
expect 'auto: native abort stops the JVM' 'exit=134' -Dbobr.hex.mode=auto -Dbobr.native.dir="$work/abort"
exit $failed
