#!/usr/bin/env bash
# Build from the committed tree and its gitlinks, regardless of local changes.
set -euo pipefail
umask 022
cd "$(dirname "$0")/.."
if [[ $# != 1 || ! $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Usage: bash scripts/package-source.sh VERSION" >&2
    exit 1
fi
version=$1
head=$(git rev-parse --verify HEAD)
source_dir="EnergyProtocolStudio-$version-source"
mkdir -p dist
work=$(mktemp -d "$PWD/dist/.source.XXXXXX")
trap 'rm -rf "$work"' EXIT

printf '%s+0.g%.8s\n' "$version" "$head" > "$work/BUILD_VERSION"
git archive --prefix="$source_dir/" --add-file="$work/BUILD_VERSION" "$head" > "$work/project.tar"
tar -xOf "$work/project.tar" "$source_dir/BUILD_VERSION" | cmp - "$work/BUILD_VERSION"

# Only ship the pinned library sources, licenses and fixtures used by this project.
add_library() {
    local library=third_party/$1 pin
    shift
    pin=$(git rev-parse "$head:$library")
    git -C "$library" archive --prefix="$source_dir/$library/" "$pin" -- "$@" > "$work/library.tar"
    tar --concatenate --file="$work/project.tar" "$work/library.tar"
}
add_library bacnet-stack src/bacnet license
add_library libiec61850 COPYING CMakeLists.txt config hal src third_party/cmake \
    examples ':(exclude)examples/tls_client_example' ':(exclude)examples/tls_server_example'

gzip -n -c "$work/project.tar" > "$work/$source_dir.tar.gz"
python3 scripts/check_privacy.py --archive "$work/$source_dir.tar.gz"
mv "$work/$source_dir.tar.gz" dist/
