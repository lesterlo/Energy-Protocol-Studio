#!/usr/bin/env bash
# The upstream publisher runs only inside a fresh, disconnected network.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v dumpcap >/dev/null || { echo "Install wireshark-common for dumpcap." >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cmake -S third_party/libiec61850 -B "$work" -DBUILD_EXAMPLES=ON -DCONFIG_IEC61850_L2_GOOSE=ON
cmake --build "$work" --target goose_publisher_example --parallel 4
test_binary() {
    cargo test --locked -p "$1" --test "$2" --no-run --message-format=json-render-diagnostics |
    python3 -c 'import json, sys
[test] = [m["executable"] for m in map(json.loads, sys.stdin)
          if m.get("executable") and m["target"]["name"] == sys.argv[1]]
print(test)' "$2"
}
test_bin=$(test_binary iec61850 goose_lab)
scl_bin=$(test_binary engine scl_lab)
publisher=$work/examples/goose_publisher/goose_publisher_example
test -x "$publisher"

# Both veth ends stay in this namespace. Private sysfs reflects only its
# interfaces. No bridge, address, default route, sudo or host configuration.
unshare --user --map-root-user --net --mount --propagation private bash -se -- "$test_bin" "$publisher" "$scl_bin" <<'LAB'
set -euo pipefail
mount -t sysfs sysfs /sys
[[ $(ls -1 /sys/class/net) == lo ]]
ip link add ept-rx type veth peer name ept-tx
ip link set ept-rx up
ip link set ept-tx up
"$2" ept-tx &
publisher_pid=$!
"$3" --ignored --exact upstream_conflicts_remain_raw_during_reload &
mapping_pid=$!
"$1" --ignored --exact receives_upstream_goose
wait "$mapping_pid"
wait "$publisher_pid"
LAB
