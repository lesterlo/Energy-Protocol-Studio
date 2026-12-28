#!/usr/bin/env bash
# Source from the workspace root in each platform's packaging script.
set -euo pipefail

VERSION=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c '
import json, sys
packages = json.load(sys.stdin)["packages"]
print(next(p["version"] for p in packages if p["name"] == "energy-protocol-tester"))
')

if [[ ${GITHUB_REF_TYPE:-} == tag && ${GITHUB_REF_NAME:-} != "v$VERSION" ]]; then
    echo "Release tag must match the workspace version (v$VERSION)" >&2
    exit 1
fi

# Use Cargo's actual artifact path, including any custom target directory or triple.
BINARY=$(cargo build --locked --release -p energy-protocol-tester --message-format=json-render-diagnostics | python3 -c '
import json, sys
[binary] = [m["executable"] for m in map(json.loads, sys.stdin)
            if m["reason"] == "compiler-artifact" and m["target"]["name"] == "energy-protocol-tester"
            and m["executable"]]
print(binary)
')
test -x "$BINARY"
BUILD_VERSION=$("$BINARY" --version)
FILE_VERSION=$BUILD_VERSION
# Only clean releases retain the public filenames. Package metadata always
# uses Cargo's version, including when packaging a development build.
if [[ -e .git ]] && head=$(git rev-parse --verify HEAD) &&
    release=$(git rev-parse --verify -q "refs/tags/v$VERSION^{commit}") &&
    [[ $head == "$release" && $BUILD_VERSION == "$VERSION+0.g${head:0:8}" ]]; then
    FILE_VERSION=$VERSION
elif [[ ${GITHUB_REF_TYPE:-} == tag ]]; then
    echo "Expected a clean build of v$VERSION at HEAD, got $BUILD_VERSION" >&2
    exit 1
elif [[ ! -e .git && -f BUILD_VERSION && $BUILD_VERSION == "$VERSION+0.g"???????? ]]; then
    # The build script validates BUILD_VERSION in official source archives.
    FILE_VERSION=$VERSION
fi

check_version() {
    local actual
    actual=$("$@" --version)
    if [[ $actual != "$BUILD_VERSION" ]]; then
        echo "Expected $BUILD_VERSION from $1, got $actual" >&2
        exit 1
    fi
}

mkdir -p dist
