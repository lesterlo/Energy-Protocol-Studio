#!/usr/bin/env bash
# Build the upstream POSIX sample and exercise it only on isolated loopback.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ $(uname -s) != Linux || $EUID == 0 ]]; then
    echo "Run this script as an unprivileged Linux user." >&2
    exit 1
fi
namespace=(unshare --map-root-user)
drop_ids=()
if [[ $# == 1 && $1 == --sudo-netns ]]; then
    # For CI runners that prohibit unprivileged user namespaces.
    namespace=(sudo -n /usr/bin/unshare)
    drop_ids=(--reuid "$(id -u)" --regid "$(id -g)" --clear-groups)
elif (( $# )); then
    echo "Usage: $0 [--sudo-netns]" >&2
    exit 2
fi

work=$(realpath "$(mktemp -d)")
trap 'rm -rf "$work"' EXIT
revision=fb90c9918081c184b1876ce0c893168cf8b5653c
git init -q "$work/OpENer"
timeout --verbose --kill-after=2s 90s git -C "$work/OpENer" fetch -q --depth 1 \
    https://github.com/EIPStackGroup/OpENer.git "$revision"
git -C "$work/OpENer" checkout -q --detach "$revision"
cmake -S "$work/OpENer/source" -B "$work/build" -DOpENer_PLATFORM=POSIX -DCMAKE_C_COMPILER=gcc
if ! cmake --build "$work/build" --target OpENer --parallel 4 >"$work/build.log" 2>&1; then
    cat "$work/build.log" >&2
    exit 1
fi

test_bin=$(
    cargo test --locked -p engine --test ethernetip --no-run --message-format=json-render-diagnostics |
    python3 -c 'import json, sys
[test] = [m["executable"] for m in map(json.loads, sys.stdin)
          if m.get("executable") and m["target"]["name"] == "ethernetip"]
print(test)'
)

# The sample reads its gateway from /proc/net/route before advertising its IP.
# Drop privileges before executing either binary. The private PID namespace
# also tears down the adapter if the test or its launcher is interrupted.
cd "$work"
"${namespace[@]}" --net --pid --fork --kill-child /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin /bin/sh -ec '
    ip link set lo up
    ip route add 127.0.0.0/8 dev lo
    exec setpriv --bounding-set=-all --no-new-privs "$@"
' sh "${drop_ids[@]}" timeout --verbose --kill-after=2s 30s bash -s -- "$test_bin" <<'LAB'
set -euo pipefail
test_args=(--ignored --exact opener_interop)
if ! "$1" "${test_args[@]}" --list | grep -Fx 'opener_interop: test' >/dev/null; then
    echo "Expected the ignored opener_interop test." >&2
    exit 1
fi
./build/src/ports/POSIX/OpENer lo >adapter.log &
adapter=$!
trap 'kill -INT "$adapter" 2>/dev/null || true; wait "$adapter" || true' EXIT
for attempt in {1..100}; do
    kill -0 "$adapter" || break
    listeners=$(ss -Hln4tu 'src 127.0.0.1 and sport = :44818')
    if [[ $listeners == *udp* && $listeners == *tcp* ]]; then
        "$1" "${test_args[@]}" --nocapture
        kill -0 "$adapter"
        exit 0
    fi
    sleep 0.05
done
echo "OpENer failed to start on isolated loopback." >&2
cat adapter.log >&2
exit 1
LAB
