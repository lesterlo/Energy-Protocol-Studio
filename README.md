# Energy Protocol Studio

Energy Protocol Studio is an open source desktop app by Lester Lo.

[Test SNMP](#test-snmp) with a local MIB, read-only queries, live watches and incoming alarms. [Test PROFINET offline](#test-profinet-offline) with a simulated DC meter or local Ethernet capture. [Test MQTT](#test-mqtt) with a client, embedded broker and synthetic energy meter. [Test EtherNet/IP](#test-ethernetip) devices, read CIP attributes and monitor meter assemblies. Browse IEC 61850 devices, poll MMS watch points, inspect station files and monitor reports on Linux, macOS or Windows. [Listen to GOOSE](#listen-to-goose) or try three simulated streams in memory. [Explore BACnet devices](#test-bacnetip-or-mstp) over IPv4 or serial MS/TP, or use the [Modbus workspace](#test-modbus-tcp-or-serial-rtu) to test TCP or serial RTU devices and inspect the exchanged bytes. The optional MCP interface shares the IEC 61850 session only.

**IEC 61850 access is read-only until you confirm a report subscription on the desktop.** Monitoring one report control block (RCB) requires reservation, enable and cleanup writes. Review the [write policy and recovery steps](#report-writes-and-recovery) before connecting to equipment. **Modbus writes and raw requests can change equipment state.** Every such request requires a separate confirmation.

![Live watch table, device tree and inspector connected to the loopback fixture](docs/watch.png)

Preview [SCL](docs/scl.png), [Reports](docs/reports.png) and [GOOSE](docs/goose-lab.png). For live measurements, install a package or build the desktop app.

## Run a packaged build

Choose a package for your platform from [GitHub Releases](https://github.com/lesterlo/Energy-Protocol-Studio/releases) or [build one locally](#build-and-test-packages). For a downloaded release, save `SHA256SUMS` alongside the package. Check the package with `sha256sum --check --ignore-missing SHA256SUMS` on Linux or compare `shasum -a 256 *.dmg` with the corresponding entry on macOS. On Windows, compare the PowerShell output from `Get-FileHash .\EnergyProtocolStudio-*-x64.msi -Algorithm SHA256` with the corresponding entry in `SHA256SUMS`.

**Windows 10 or 11 x64** — verify the source and checksum before opening the unsigned MSI. Installation requires administrator approval and adds a Start menu shortcut for all users. The executable is `%ProgramFiles%\Energy Protocol Studio\energy-protocol-studio.exe`. The installer includes the Visual C++ runtime alongside the app. Only [live GOOSE capture](#listen-to-goose) needs a separate Npcap installation. Uninstalling from **Settings → Apps** leaves each user's configuration intact.

**Linux x86-64** requires X11 or Wayland and a wgpu-compatible graphics driver. From the directory containing the package, use one of the following options.

- **Debian or Ubuntu** — run `sudo apt install ./energy-protocol-studio_*_amd64.deb`, then launch Energy Protocol Studio from the applications menu or run `energy-protocol-studio`.
- **AppImage** — run `chmod +x EnergyProtocolStudio-*-x86_64.AppImage`, then `./EnergyProtocolStudio-*-x86_64.AppImage`. If FUSE is unavailable, append `--appimage-extract-and-run`.

Both formats use the host's glibc, libstdc++ and desktop libraries. A package built on a newer distribution can require newer libraries than your system provides. The release workflow builds on Ubuntu 24.04. For older systems, build locally or on the oldest distribution you intend to support.

**macOS 12 or later** — open the `arm64` DMG for Apple Silicon. On Intel Macs, [build a native DMG locally](#build-and-test-packages). Drag **Energy Protocol Studio.app** into Applications. The app is ad hoc signed and lacks Apple notarization. Gatekeeper may block downloaded builds. Verify the source and checksum before using **System Settings → Privacy & Security → Open Anyway**.

## Build and run

Install Rust 1.95 or newer with Cargo, Git, CMake 3.20 or newer, Perl, a C compiler and a C++17 compiler. The MQTT TLS tests and lab use the OpenSSL CLI.

**Windows x64** — use stable Rust for `x86_64-pc-windows-msvc`. Install Visual Studio 2022 or its Build Tools with **Desktop development with C++**, the Windows SDK and x64 MSVC tools. Put Strawberry Perl, CMake, Git and OpenSSL on `PATH`. Extract the [Npcap SDK 1.17](https://npcap.com/dist/npcap-sdk-1.17.zip). The build uses only the headers. The SDK archive's SHA-256 digest is `ab7e1a6cb8d07427e0071ec11be380bd9d2bb19ae6ab3f5ede0698c301638258`. Start 64-bit PowerShell 7.4 or newer from the **x64 Native Tools Command Prompt**. Choose a short writable Cargo output path to avoid Windows path limits and point `NPCAP_SDK_DIR` at the folder containing `Include\pcap\pcap.h`.

```powershell
$env:CARGO_TARGET_DIR = 'C:\eps-target'
$env:NPCAP_SDK_DIR = 'C:\path\to\npcap-sdk'
$env:OPENSSL_SRC_PERL = 'C:\Strawberry\perl\bin\perl.exe'
```

**Linux and macOS** also require Make. On macOS, use Xcode Command Line Tools and install CMake. For the TLS fixtures, run `brew install openssl@3` and `export PATH="$(brew --prefix openssl@3)/bin:$PATH"`. On Debian or Ubuntu, the following packages cover the native build dependencies and a Vulkan software driver.

```sh
sudo apt-get install build-essential cmake git perl ca-certificates openssl pkg-config libwayland-dev libxkbcommon-dev libx11-dev mesa-vulkan-drivers
```

Use an X11 or Wayland desktop with a wgpu-compatible graphics driver on Linux. SCL import and CSV export use the desktop's XDG file chooser portal. macOS uses Metal and native file dialogs.

From the repository root, initialize the pinned dependencies and build the app. Skip the Git command when using the release's `EnergyProtocolStudio-<version>-source.tar.gz` archive, which includes the required sources from both libraries.

```sh
git submodule update --init third_party/libiec61850 third_party/bacnet-stack
cargo build --locked --release -p energy-protocol-studio
```

Run `./target/release/energy-protocol-studio` on Linux or macOS. On Windows, run `& "$env:CARGO_TARGET_DIR\release\energy-protocol-studio.exe"` in the same PowerShell session.

Use `cargo run --locked` for a development build. The app starts disconnected. It restores the selected profile, theme and panel layout. MCP, polling, report monitoring, GOOSE capture and simulation start off. The SCL catalog starts empty.

### Identify a build

Open **About** at the bottom of the protocol sidebar in any workspace, or use **Help → About** in IEC 61850. **Copy version** copies the full build identifier. For the same value without opening a window, run `energy-protocol-studio --version`.

In the fictional build identifier `0.0.1+60.g1a2b3c4d.dirty`, `0.0.1` is the Cargo version, `60` counts commits since the nearest reachable `vX.Y.Z` tag and `1a2b3c4d` identifies the commit. The optional `.dirty` suffix indicates staged or unstaged changes to tracked files at build time. Untracked files are ignored.

With no reachable release tag, the count includes all commits reachable from HEAD. Shallow clones omit the count. Official source archives include a `BUILD_VERSION` file so builds retain the release identifier without Git. Other builds without Git metadata show the Cargo version alone.

## Build and test packages

Start with the build dependencies and initialized submodules above. All packaging scripts use Cargo's locked release build and write to `dist/`. The Linux and macOS scripts also require Python 3. They verify the embedded version and check that the packaged MCP relay reports a disabled endpoint in an isolated configuration.

Development filenames include the full build identifier, for example `EnergyProtocolStudio-0.0.1+60.g1a2b3c4d.dirty-arm64.dmg`. Clean releases tagged to match the Cargo version keep short filenames such as `EnergyProtocolStudio-0.0.1-arm64.dmg`. The Debian package, macOS bundle and Windows MSI use the numeric Cargo version internally.

On Windows, install the .NET 8 SDK and the Visual Studio x64 VC runtime redistributable files. Review the [WiX 7 license](https://github.com/wixtoolset/wix/blob/v7.0.1/OSMFEULA.txt) and [maintenance fee FAQ](https://docs.firegiant.com/wix/osmf/faq/) before packaging. The script passes `-acceptEula wix7` to WiX. The fee applies to revenue-generating use by organizations with at least US$10,000 in annual gross revenue. Personal noncommercial builds and users installing the resulting MSI incur no WiX fee.

```powershell
dotnet tool install --global wix --version 7.0.1
pwsh -File scripts/package-windows.ps1
```

The script creates `dist/EnergyProtocolStudio-<version>-x64.msi`. To exercise installation, upgrade and removal, append `-TestInstall` in an elevated shell on a disposable Windows machine without an existing installation.

On 64-bit x86 Debian or Ubuntu, install the packaging tools and run the Linux script. It downloads the pinned AppImage runtime from GitHub and checks its SHA-256 digest. To test the Debian payload without installing it, extract it to a temporary directory. Close each app before starting the next.

```sh
sudo apt-get install curl desktop-file-utils dpkg-dev python3 squashfs-tools
./scripts/package-linux.sh
# Use the version printed in the package filenames by the script.
version=0.0.1+60.g1a2b3c4d.dirty
deb="dist/energy-protocol-studio_${version}_amd64.deb"
dpkg-deb --info "$deb"
test_dir=$(mktemp -d)
dpkg-deb --extract "$deb" "$test_dir"
"$test_dir/usr/bin/energy-protocol-studio"
./dist/EnergyProtocolStudio-"${version}"-x86_64.AppImage
```

On a Mac, build for the native architecture. The script checks that the executable links to Apple’s system libpcap, verifies the DMG and checks the app signature on the mounted image. Open the local app for a desktop smoke test.

```sh
./scripts/package-macos.sh
open "dist/Energy Protocol Studio.app"
```

For a functional test, use the [local IED walkthrough](#try-a-local-ied) with the packaged app.

## Test SNMP

Open **SNMP** in the desktop app. See the [workspace design previews](docs/design/snmp/). The manager reads one agent over UDP (default port `161`). To try it without equipment, start the synthetic meter from the repository root.

```sh
cargo run --locked -p engine --example snmp_sim
```

1. Select **SNMPv2c**, enter agent `127.0.0.1`, port `1161` and community `public`. **Connect** prepares the UDP session. **Test agent** reads `sysUpTime.0`. If the agent returns `noSuchObject` or `noSuchInstance`, the manager tries one GETNEXT from `1.3.6.1.4.1` (enterprises). **Requests** shows the readable OID or an error. Manual GET requests never use this fallback.
2. In **MIB Browser**, choose **Load MIBs** and open [EXAMPLE-METER-MIB.mib](docs/EXAMPLE-METER-MIB.mib). Select `meterVoltage` and choose **Read**. The scalar instance `.0` returns a raw Gauge32 of `2305`, displayed as **230.5 V**.
3. Choose **Add to watch**. Read once or poll at the default 1 s interval (100 ms minimum). Failed reads flag the point and preserve its last good value and UTC time. Stop polling before sending a manual request.
4. In **Requests**, use **GET** with `EXAMPLE-METER-MIB::meterVoltage.0` or its numeric OID `1.3.6.1.4.1.32473.1.1.1.0`. Separate multiple OIDs with commas. Numeric requests work without a MIB. Try **WALK** or **BULKWALK** on `1.3.6.1.4.1.32473.1.1` for all six readings. **GETNEXT** and **GETBULK** can return objects outside that subtree. Use 1–100 repetitions for bulk operations.
5. In **Traffic**, match each request to its outcome by the local exchange ID. Inspect decoded bindings, UTC time and latency. Byte totals include retries and SNMPv3 discovery. A timeout is a local outcome. The manager keeps no raw packets.
6. Disconnect and select **SNMPv3**. Try user `reader`, security level `authPriv`, SHA-256 with `example-auth` and AES-128 with `example-priv`. Leave the context empty or enter `lab`. Reconnect and test the agent again. Stop the simulator with Ctrl+C.

Use these example credentials only on loopback. SNMPv2c exposes the community and values in plaintext. SNMPv3 USM supports `noAuthNoPriv`, `authNoPriv` and `authPriv` with no automatic downgrade. Only `authPriv` encrypts the values. Match the agent's authentication and privacy algorithms. For AES-192 and AES-256, **B** means Blumenthal and **R** means Reeder key extension.

### Receive SNMP alarms

The **Listener** runs independently of the manager. Open **SNMP → Alarms**, set **Bind address** and **Source IP** to `127.0.0.1` and leave **UDP port** at `1162`. Choose **SNMPv3**, user `reader`, context `lab`, `authPriv`, SHA-256 with `example-auth` and AES-128 with `example-priv`. Choose **Start listener** and wait for **Listening**. Stop any previous simulator with Ctrl+C, then run the following command.

```sh
cargo run --locked -p engine --example snmp_sim -- --alarms v3
```

- The meter sends eight notifications, four seconds apart. In **Active**, select the critical voltage alarm and choose **Acknowledge**. This marks it reviewed locally. A current warning appears alongside it. The voltage update keeps the acknowledgment. Only a clear from the meter ends each occurrence.
- In **History**, check for two raises, an update, a duplicate, a late revision, an unknown Trap and two clears. Select a row to inspect its origin, security level, ordered bindings and response status. Load the example MIB for names and descriptions. Informs get automatic protocol replies. Traps get none.
- The manager can keep reading UDP port `1161` during and after this sequence. The alarm readings are scripted snapshots independent of the fixed polling samples. Stop the simulator with Ctrl+C. To repeat with **SNMPv2c**, stop the listener, choose community `public`, restart it and substitute `--alarms v2c` in the command. Running without arguments starts only the read-only agent.

See the [synthetic meter alarm profile](docs/snmp-alarms.md) for notification OIDs, field types, units, delivery rules and retention limits. On another network, bind one local interface, allow one literal sender IP of the same address family and confirm the non-loopback endpoint. Prefer authenticated, encrypted SNMPv3.

## Test PROFINET offline

Open **PROFINET** in a [source build](#build-and-run). **Lab** runs a synthetic DC meter and controller in memory. **Replay** reads one local capture. Both start idle and transmit nothing. They require no PLC, Go installation, capture helper or network privileges. Direct IO, passive capture and physical commissioning are unavailable.

### Follow a simulated measurement

1. Select **Start lab**. In **Watch**, stream `C000` carries DC voltage, DC current and temperature in one module. Stream `C001` carries only consumer status (IOCS) in the reverse direction. Both use VLAN 0 and a 16 ms period. The 16-bit CycleCounter advances by 512 ticks, including a normal wrap from `FE00` to `0000`.
2. Choose the **Frame** number for **DC voltage**. **Traffic** pins the exact frame. The voltage starts at 24.0 V and varies over time. In the first tagged input frame, zero-based bytes 23–26 contain the ASCII marker `DEMO`. Byte 27 gives voltage quality (`A5` for good). Bytes 28–31 contain `00 00 C0 41` (little-endian Float32). Current and temperature follow in the same five-byte format. Byte 42 is the module provider status (IOPS `80`). Bytes 60–63 carry the counter, DataStatus `35` and TransferStatus `00`.
3. In **Watch**, try **Bad quality** on DC voltage, **Bad IOPS** on module 1 or **Bad APDU** on the input stream. Invalid samples preserve the last good value and UTC time. Select that time to inspect the earlier sample. An unpinned frame eventually shows **Frame expired**.
4. **Pause input** leaves return traffic running. After three missed periods (48 ms), input becomes stale. **Restore** resumes normal traffic. **Skip cycle** omits one input. Check **Diagnostics** for intervals, age, gaps, duplicates, reordering, wraps and local drops. A counter gap alone cannot establish network loss.
5. **Pause** freezes both directions. Check the dropped and expired counts. For matching snapshots, use **Export CSV** in Watch and **Export PCAP** in Traffic while paused, keeping the same frame selection and layouts. The CSV column `pcap_record` gives the one-based record number in the exported PCAP or `expired` if the frame is no longer available. **Stop** keeps the final view available and allows a source change. **Reset** clears session history and mappings.

### Commission the simulated meter

1. In a running or paused Lab, open **Virtual commissioning…**. Select **Meter** (`02:00:00:00:00:02`). Check that **Current** shows `meter-lab / 192.0.2.2` in a fresh session.
2. Select **Station name**, enter `meter-01`, leave **Permanent within this lab session** unchecked and select **Preview**. Compare **Current** and **Requested**, then select **Apply**. Check for **Change applied. Readback verified.** and the updated name in the sidebar.
3. Select **IPv4**, enter `192.0.2.15` and check **Permanent within this lab session**. Select **Preview**, confirm the permanent change and select **Apply**. **Restart meter** should restore `meter-lab` and keep `192.0.2.15`. Starting a new Lab session restores both defaults.

For a rejection test, check **Simulate meter rejection** in the preview before applying. The settings should stay unchanged. To test an interrupted response, select **Apply and interrupt readback**, then **Read back** to check the outcome. The simulator never retries automatically. The **Writable** fixture has independent settings and its own **Restart fixture** button. All changes stay in Lab memory. The cyclic frames still identify the meter by MAC address.

### Replay an Ethernet capture

Generate the local fault and recovery sequence from the repository root. Choose a new output path.

```sh
cargo run --locked -p engine --example profinet_lab -- demo.pcap
```

Select **Replay → Choose file**, open `demo.pcap` and select **Start replay**. Choose stream `C000`, **Demo inputs / 3 channels** and **Apply layout**. Repeat for `C001` with **Demo return / Status only**. Layouts apply to retained frames even at end of file. The fixture declares a stripped frame check sequence (FCS). For other files with no FCS metadata, select **Stripped** or **Included** before replay only when known. Unknown boundaries leave frames raw.

Both directions can share a FrameID. Replay identifies streams by ordered source and destination MAC, VLAN and FrameID. Try the [six-frame virtual capture](crates/engine/tests/fixtures/profinet-virtual.pcap) generated by the [Go test](scripts/profinet-m1/fixture_test.go). Set FCS to **Stripped** before starting replay. Both directions use `C000`. Apply the input layout to the source MAC ending in `02` and the status-only return layout to the source ending in `01`. The middle input has bad IOPS. The final input shows 26.0 V, 2.5 A and 21.0 °C.

Replay accepts classic Ethernet PCAP 2.4 up to 64 MiB and complete frames up to 1,522 bytes. PCAPNG is unsupported. Use the demo layouts only for matching synthetic streams. For another cyclic RT_CLASS_1 stream, select **Manual → Edit manual layout**. Specify direction, IO length including status, separate padding, optional period and points. Count offsets from the first byte after FrameID. Set type, byte order, scale, units and the status offsets and masks. Without mapped IOPS, quality stays unknown. IOCS reports consumer feedback separately.

## Test MQTT

Open **MQTT** in the protocol sidebar. The [client](docs/mqtt.png) connects to an external broker or to the [embedded broker](docs/mqtt-broker.png). You can run both at once. Switching workspaces leaves both running. Each starts stopped when you open the app.

| Transport | Default port | Settings |
| --- | ---: | --- |
| MQTT over TCP | 1883 | Plaintext |
| MQTTS | 8883 | TLS |
| WS | 8083 | Plaintext WebSocket, path `/mqtt` |
| WSS | 8084 | TLS WebSocket, path `/mqtt` |

The client defaults to MQTT 3.1.1 and also supports MQTT 5.0. Use a bare hostname or IP address and a unique client ID. Reusing an ID can disconnect another client. Set keepalive in seconds. **Clean session** (3.1.1) or **Clean start** (5.0) discards the previous session on connect. For 5.0, set a positive expiry in seconds to keep a session after disconnect. **Automatic reconnect** restores client subscriptions after a connection loss.

**Publish and Last Will can operate equipment.** Review the destination, topic, QoS, retain flag and exact payload before confirming. A broker can publish a Will after an unexpected disconnect, including during automatic reconnects. A received acknowledgment alone cannot establish what a device did. If delivery times out, check device state before retrying.

### Try the local MQTT meter

1. Choose **Broker** in the left panel. Keep the loopback address `127.0.0.1` and MQTT port `1883`. Select **Start broker** and wait for **Running**.
2. Choose **Client**, keep the defaults and select **Connect**. In **Topics**, subscribe to `energy/+/+` at QoS 1. The `+` wildcard matches one level. Use `energy/#` to include deeper branches.
3. From the source tree, run the synthetic meter. The desktop package includes the broker. The meter requires the [build prerequisites](#build-and-run).

   ```sh
   cargo run --locked -p engine --example mqtt_meter
   ```

4. In **Topics**, select `energy/meter01/telemetry`. Expect `{"voltage":230,"current":12.5,"power":2875,"frequency":50}` once per second and separate `voltage`, `current`, `power` and `frequency` topics under `energy/meter01`. Select each topic to inspect the latest sample, receive interval and number of samples still in history. **Broker** shows connected clients, subscriptions and retained topics.
5. On `energy/meter01/telemetry`, enter JSON pointer `/power`, unit `W` and a stale timeout longer than the meter interval. Choose **Add to watch**. Repeat for `/voltage` in V and `/current` in A, or leave the pointer blank to watch an entire topic. **Watch** preserves the last good sample and time if a later payload is malformed or a field is missing.
6. In **Publish**, enter topic `energy/meter01/command` and UTF-8 payload `read`, choose QoS 1 and leave **Retain** off. Choose **Review publish**, then **Confirm send**. Look for the response on `energy/meter01/response`. In **Traffic**, select a row to inspect the original bytes, QoS, retain flag, acknowledgments and available MQTT 5 properties. The formatted JSON preview accepts up to 16 KiB and shows up to 4 KiB. **Hex** and **Raw** show the full payload.
7. To test retained messages, publish a value on a separate lab topic such as `energy/lab/test` with **Retain** enabled. Unsubscribe and resubscribe to see the replay. To remove the retained value, publish an empty UTF-8 payload with **Retain** to that same topic and choose **Confirm delete**.

Stop the meter before rerunning it with options after `--`. Try `--fault malformed` or `--fault binary` to exercise malformed JSON and non-UTF-8 data. The binary topic `energy/meter01/binary` carries `00 FF 80 2A`. Use `--fault loss` to observe the retained status change from `online` to `offline` through the Last Will on `energy/meter01/status`, then check for stale readings. Restart the meter normally to verify recovery.

To try the gateway profile, subscribe to `demo/#` **before** starting the meter with `--topic demo/gateway --interval 60`. Check for an immediate, non-retained `online` message on `demo/gateway/status` and the first reading on `demo/gateway` after 60 seconds. Both use QoS 1. Set the stale timeout above 60 seconds.

### Try all four listeners

For a loopback TLS fixture, use OpenSSL to create a short-lived private CA and server identity. Keep these keys inside the temporary directory. Select the CA file only for this lab. Use a Unix shell for the following commands. On Windows, use Git Bash with `export MSYS2_ARG_CONV_EXCL=/CN=` to preserve the OpenSSL subject names.

```sh
lab=$(mktemp -d)
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=Lab \
  -keyout "$lab/ca.key" -out "$lab/ca.crt"
openssl req -newkey rsa:2048 -nodes -subj /CN=localhost \
  -keyout "$lab/server.key" -out "$lab/server.csr"
printf 'subjectAltName=IP:127.0.0.1,DNS:localhost\nextendedKeyUsage=serverAuth\n' > "$lab/ext"
openssl x509 -req -days 1 -in "$lab/server.csr" -CA "$lab/ca.crt" \
  -CAkey "$lab/ca.key" -CAcreateserial -extfile "$lab/ext" -out "$lab/server.crt"
echo "$lab"
```

Disconnect the client, stop the broker and select all four listeners on `127.0.0.1`. Set **Certificate chain** to `server.crt` and **Private key** to `server.key` in the printed directory. Start the broker. Connect the desktop client by WS on port 8083 and subscribe to `energy/+/+`. Run the following in the same shell as the OpenSSL commands.

```sh
cargo run --locked -p engine --example mqtt_meter -- --transport tls --port 8883 --ca "$lab/ca.crt" --v5
```

Confirm the live readings cross from MQTTS to WS. Repeat with the desktop client set to WSS on 8084, path `/mqtt`, and **Custom CA** set to `ca.crt`. Resubscribe after reconnecting manually. Stop the meter, disconnect the client and stop the broker when finished. Delete the temporary directory and keys.

### Connect to an MQTT network

- **TLS** verifies the server name and certificate chain using system roots or a selected custom CA. Supply PEM certificates and keys. MQTTS and WSS share the broker certificate. To use mutual TLS, enable **Require client certificate**, select the **Client CA** and configure clients with a trusted certificate and matching key. Disable plaintext listeners to require TLS on every connection.
- **WebSockets** use subprotocol `mqtt`. Match the path at both ends. For browser clients, enter exact comma-separated origins such as `https://lab.example`. An empty list allows any browser origin, even on loopback.
- **LAN** access requires an explicit bind IP, desktop confirmation and a username/password pair or an explicit **Anonymous isolated lab** opt-in. Use this broker on an isolated test network only. Plain MQTT and WS expose credentials and payloads. All enabled listeners share the same broker state. A startup failure closes the whole listener set.
- **Meter options** include `--host`, `--port`, `--transport tcp|tls|ws|wss`, `--path`, `--v5`, `--ca`, `--cert`, `--key` and `--username`. Supply the password via the `MQTT_PASSWORD` environment variable.

## Test EtherNet/IP

Use the read-only desktop client to identify devices, read a CIP attribute or inspect an assembly. The [traffic inspector](docs/ethernetip-traffic.png) shows the response bytes for a product name request.

### Try the local EtherNet/IP simulator

Start the simulator from the repository root and leave it running.

```sh
cargo run --locked -p engine --example ethernetip_sim -- 44819
```

1. Open **EtherNet/IP**. Choose **Use simulator address** to fill in `127.0.0.1` and port `44819`, then **Discover**. Expect **EPS Loopback** in **Devices**. Choose **Use target**, then **Connect** to open a TCP session. You can also connect directly without discovery.
2. In **Objects**, choose **Identity · Product name** and **Read**. The path is class `1`, instance `1`, attribute `7`. Expect the same name as a `SHORT_STRING`. Change the attribute to `99` and choose **Read** again. Expect CIP status `0x14` (attribute unsupported). You can continue using the session.
3. In **Assemblies**, set instance `100`, check **Decode demo meter · 4 fields** and choose **Read**. Look for 24 bytes and four measurements with units and quality. Choose **Add to watch**.
4. In **Watch**, choose **Read once** for a single update or **Start polling** for repeated reads. The default interval is 1,000 ms and the minimum is 100 ms. While polling, switch protocols, then return and check that the observation time advanced.
5. Choose **Show response** to pin the sample's frame in **Traffic**. Compare the decoded summary with the hexadecimal bytes. Choose **Follow latest** to resume following incoming frames.
6. Disconnect and check that the last reading is marked **Stale**. Reconnecting to the same address and port retains the watch list. Restart polling explicitly. Connecting to a different endpoint clears the watch list.

The simulator accepts one TCP client at a time. Stop it with Ctrl+C. To test a failure, restart with a mode after the port, for example `44819 invalid-quality`. The modes `timeout`, `unsupported`, `malformed`, `invalid-quality` and `disconnect` affect reads of assembly 100 data. In `invalid-quality` mode the CIP request succeeds, but the current reading is invalid. Restart without a mode to restore normal operation.

The simulator uses class `4`, instance `100`, attribute `3`. Its **Demo meter · 24 bytes** assembly starts with the ASCII marker `EPT1`, followed by voltage (V), current (A), active power (W) and frequency (Hz). Each field contains a little-endian REAL followed by a quality byte. Only quality `1` and a finite value yield a reading. Quality `0` means unavailable and `2` means invalid. The UTC time reports when the app observed the data.

### Connect to EtherNet/IP equipment

On an authorized test network, enter the target IPv4 address and port (normally `44818`). For UDP discovery, set the local IPv4 address or leave `0.0.0.0` for automatic selection. Choose **Local broadcast** and **Send broadcast** to send one ListIdentity request to `255.255.255.255`. Choose **Discover** to query only the specified target. Verify the responding address before connecting. Operating system routing determines the TCP source address.

Use Identity, Assembly, TCP/IP Interface or Ethernet Link presets as starting points. Enter the numeric class, instance and attribute and select the type specified in the device manual. Instance zero addresses the class. The client sends unconnected `Get_Attribute_Single` requests. The response generally carries no type information. Use **Raw** for unknown layouts. A device may reject explicit reads of its assembly data.

## Test BACnet/IP or MS/TP

The BACnet client is read-only. Preview the [object browser](docs/bacnet.png) and [watch list](docs/bacnet-watch.png).

### Try the local BACnet simulator

From the repository root, start one simulator and leave it running. Select **BACnet** in the desktop app. On Windows, use BACnet/IP for this lab. The virtual MS/TP port requires Unix.

- **BACnet/IP** — Run `cargo run --locked -p engine --example bacnet_sim -- ip 47809`. Keep the local interface `127.0.0.1`, local port `47808` and target `127.0.0.1:47809`. If the simulator port is busy, replace `47809` with `0` and enter the printed target address.
- **MS/TP** — On Linux or macOS, run `cargo run --locked -p engine --example bacnet_sim -- mstp`. Select **MS/TP**, paste the printed virtual serial port path and use 38400 baud, 8 data bits, no parity and 1 stop bit. Keep **Local MAC** at `0` and **Target MAC**, **Max Master** and **Max Info Frames** at `1`.

1. Choose **Connect**, then **Discover** to send a directed Who-Is request. Leave the device ID range blank. Look for an I-Am from device `1001` in **Devices**.
2. Choose **Browse objects**. The Energy Meter Simulator exposes eight objects including the Device itself. Select **Voltage** to read common properties such as Present Value and Units. Voltage varies from 230.5 to 231.4 V. Current, active power, frequency and energy also change every second. Breaker Status and Operating Mode alternate every five seconds.
3. Choose **Add to watch** for a single property or **Watch page values** for the seven measurements. In **Watch**, choose **Read once** or **Start polling**. Check the value, quality, UTC time and latency. Polling defaults to 1000 ms with a minimum of 100 ms. A failed read marks the last value stale. Choose **Stop polling** to pause.
4. In **Traffic**, select a timestamp to inspect a frame's decoded summary and hexadecimal bytes. Choose **Follow latest** to resume tracking new frames.

For a direct read without discovery, connect and open **Objects**. If a device is selected, choose **Use direct target**. Enter the numeric fields below and choose **Read**. **Properties** requests several common properties using ReadPropertyMultiple.

| Type | Instance | Property | Index | Expected result |
| --- | --- | --- | --- | --- |
| `0` | `1` | `85` | blank | Analog Input 1, Present Value (voltage) |
| `8` | `1001` | `76` | `0` | Device Object_List length, `8` |
| `8` | `1001` | `76` | `1`–`8` | The object identifier at that one-based index |

Press Ctrl+C to stop the simulator. To test error handling, append `no-rpm` to either command to reject ReadPropertyMultiple and exercise fallback to individual reads. Append `timeout` instead to answer discovery only. The client defaults to a 1200 ms timeout and zero retries.

### Connect to BACnet equipment

Use an authorized test network. For BACnet/IP, enter a local interface IPv4 address and the device's IPv4 address and UDP port (typically `47808`). For local subnet discovery, bind to `0.0.0.0`, set **Broadcast** to the subnet broadcast address and port, then choose **Broadcast**. Use the device ID range to limit replies. For MS/TP, use an automatic-direction RS-485 adapter with read and write access. On Windows, enter its COM port, such as `COM3`. Match the bus baud rate and assign a unique local master MAC at or below the configured Max Master.

The client supports direct MS/TP and local IPv4 links with unsegmented APDUs up to 480 and 1476 bytes respectively. It does not support writes, change-of-value subscriptions, routing, BBMD registration or BACnet/SC.

## Test Modbus TCP or serial RTU

Try the [local Modbus simulator](#try-the-local-modbus-simulator) without hardware, or use an authorized device on a trusted network or serial bus. Check the manufacturer's register map before sending requests to equipment.

1. Open **Modbus** in the navigation rail. Choose TCP (default `127.0.0.1`, port `502`) or **Serial RTU**. For RTU, use **Refresh** or enter the device path manually, for example `/dev/ttyUSB0` on Linux, `/dev/cu.usbserial-…` on macOS or `COM3` on Windows. Your user needs read and write access to the port. Match the device's baud rate, parity and stop bits. The defaults are 9600 baud, 8 data bits, even parity and 1 stop bit.
2. Check the unit ID (default `1`, TCP 0–255, RTU 1–247) and timeout (default 3000 ms). Choose **Connect**. This opens the transport. A successful read verifies that the addressed device responds.
3. Choose a read function and enter a **zero-based wire address**. If the manual calls the first holding register 40001, enter `0` for that register with FC03. The default request reads one holding register at address 0. Use **Read once** to inspect values, latency and the TX/RX bytes.
4. **Start polling** repeats typed reads at the chosen interval (default 1000 ms, minimum 100 ms). Only one request runs at a time. **Stop polling** lets the active read finish. An error stops manual polling. Use **Disconnect** to cancel an exchange and close the session.

| Function code | Operation | Quantity per request |
| --- | --- | --- |
| 01, 02 | Read coils or discrete inputs | 1–2000 bits |
| 03, 04 | Read holding or input registers | 1–125 registers |
| 05, 06 | Write one coil or holding register | 1 |
| 15, 16 | Write multiple coils or holding registers | 1–1968 coils or 1–123 registers |

For writes, enter coil values as `0` or `1` and unsigned register values as decimal or `0x` hex. Separate multiple values with spaces or commas. Choose **Review & send…**, verify the endpoint, unit, addresses, values and encoded frame, then **Send once**.

**Raw PDU** accepts function codes 1–127 and 0–252 hex data bytes. For example, function `3` with data `00 00 00 02` reads two holding registers starting at address 0. The app adds the function byte and transport framing. For RTU, **Reply bytes** optionally specifies the total expected response length including unit, function, data and CRC (9 for this example). Leave it blank to detect the end by bus silence. Specify a known length when an adapter delivers the reply in separate chunks. Raw requests always require review, even for familiar read codes.

**A timeout or disconnect after sending a write or raw request leaves the outcome unknown.** The app never retries the request automatically. Check the wire log and verify the device state before considering another write. Timeouts and malformed replies close the connection. A valid Modbus exception reports the device's error and leaves the connection open.

### Try the local Modbus simulator

From the repository root, run one of the following commands. Leave the simulator running and open **Modbus** in the desktop app. On Windows, use TCP for this lab. The virtual RTU port requires Unix. [View an example session](docs/modbus.png).

- **TCP** — Run `cargo run --locked -p engine --example modbus_sim -- tcp 1502`. Connect to `127.0.0.1` on port `1502`. If the port is busy, replace `1502` with `0` and use the port printed by the simulator.
- **Serial RTU** — On Linux or macOS, run `cargo run --locked -p engine --example modbus_sim -- rtu`. Paste the printed virtual port path into **Serial port**. Select **None** for parity and keep 9600 baud, 8 data bits and 1 stop bit.

Set **Unit ID** to `1`, choose **Connect** and try these requests against a fresh simulator. For each write or raw request, verify the simulator endpoint under **Review & send…** before choosing **Send once**.

| Request | Expected result |
| --- | --- |
| FC03, address `0`, quantity `2` | Holding registers read `1000` and `1001`. |
| FC06, address `0`, value `42` | The simulator acknowledges the write. |
| Repeat the FC03 read | The registers now read `42` and `1001`. |
| **Raw PDU**, function `0x41`, hex data `AA BB`, RTU **Reply bytes** `6` | The simulator's vendor function echoes `AA BB`. |
| FC03, address `256`, quantity `1` | Exception `0x02` (illegal data address). Valid addresses are `0`–`255`. |

Press Ctrl+C in the simulator terminal to stop it. Restarting resets the values. For automated loopback tests, run `cargo test --locked -p engine --test modbus`. The tests start their own peers.

### Read a device template

1. Connect to the simulator above. Open **Device Template** and choose **Open JSON…** or drop the [sample profile](crates/engine/examples/modbus_sim/profile.json) into the workspace. Importing a file sends no requests.
2. Choose **Select visible** and **Read once**. The nine points take four requests. The first four rows should each show 230 V. Holding registers 100–107 store that voltage in four different orders. Registers 108–109 contain the ASCII label `ABCD`, and register 110 stores `5000`, scaled by `0.01` to 50 Hz.
3. Inspect a point and choose **Open in Hex Viewer** to see the response at that point's byte offset. [View the template example](docs/modbus-template.png).
4. Use **Start polling** for repeated scans and **Stop reads** to let the current request finish. The interval applies to a whole scan, with a minimum of 100 ms. Filtering keeps earlier selections, including hidden rows. Use **Clear selection** before choosing a new subset.

The app combines adjacent or overlapping points with the same function code up to the protocol limits above. It skips gaps and issues one read at a time. A device exception marks the affected group and allows the next group to run. A timeout or malformed response closes the connection.

Two JSON formats are supported. Both use zero-based wire addresses and allow reads only.

- **Gateway profile** — Supply one definition with `id`, `display_name` and 1–128 `points` (512 KiB file limit). Each point needs a unique ID and display name. Defaults are FC03, address 0 and `u16`. FC01 and FC02 require `bool`. FC03 and FC04 support Boolean values, signed and unsigned 16/32/64-bit integers, 32/64-bit floats, ASCII (1–64 bytes) and packed BCD (1–8 bytes). Specify `length` in bytes for ASCII and BCD. IEC references and revision collections are unsupported.
- **Modbus register map** — Use an exported `ept.modbus-register-map.v1` file (16 MiB limit) with 16-bit registers and high word first. Compatible exporters may replace `ept` with a namespace of exactly three lowercase ASCII letters. Only mapped FC03 and FC04 registers generate reads. **Details** shows reserved blocks and map metadata.

### Inspect Modbus bytes

Choose **TX** or **RX** in the traffic log. In **Hex Viewer**, switch between **Full frame** and **Payload**, click a starting byte and choose the data type. Offsets count from byte zero of the complete frame. [View the hex example](docs/modbus-hex.png).

For example, read FC03 at address 100 with quantity 2 on the simulator. Select the first RX payload byte and `F32`. The bytes `43 66 00 00` decode to 230 in ABCD order. Changing the order leaves the recorded frame untouched.

| Order | Gateway word order | Gateway byte order within each word |
| --- | --- | --- |
| ABCD | high-first | high-first |
| BADC | high-first | low-first |
| CDAB | low-first | high-first |
| DCBA | low-first | low-first |

Low word first reverses all 16-bit words. For odd byte lengths, the decoder applies ordering before trimming register padding. Gateway `invalid_raw` codes match these reordered bytes as uppercase hex before bit extraction and scaling. Bit zero is the least significant bit. Unscaled integers retain all 64 bits. Numeric scaling uses double precision for `value × scale + addend`, so large integers can round. ASCII and UTF-8 trim trailing spaces and NULs.

## Try a local IED

Run the synthetic server in a second terminal. It listens on the IPv4 loopback interface and prints each requested RCB write to stderr within about half a second. Leave it running while testing and stop it with Ctrl+C.

```sh
cargo run --locked -p iec61850 --features fixture --example fixture -- 18102
```

1. Choose **File → New profile**. Name it `Local fixture`, use host `127.0.0.1` and port `18102`. The default is port 102, so change it for this demo. The default connect timeout, request timeout and polling interval are 5,000, 3,000 and 1,000 ms.
2. Save the profile, select **Connect**, then open **SyntheticLD0**. The device tree loads on demand. Search filters loaded attributes. Select **Load more** when a server returns another page.
3. Select **GGIO1 → MX → Values → mag**, or enter `SyntheticLD0/GGIO1.Values.mag` and functional constraint `MX` in the inspector. Select **Read**. The fixture changes this floating-point value every half second.
4. Select **Watch**, then **Start** in the watch table. Select a row to inspect its latest value and type, device quality and device time. **Observed** is the app's UTC time. Some objects provide no quality or time. A missing field and its diagnostic appear separately from a failed read.
5. Select **Pause** to stop polling, **CSV** to export retained samples, or the row's **×** to remove a point. Disconnect before editing or deleting a profile. Watch points stay with their profile.

Additional fixture examples include `SyntheticLD0/GGIO1.Values.count` with `MX` for a signed integer outside JavaScript's safe range and `SyntheticLD0/GGIO1.State.stVal` with `ST` for a Boolean. Open **SyntheticLarge** to exercise pagination.

Use **Ctrl+K** on Linux or Windows, or **⌘K** on macOS for the command palette. With the same modifier, **N** creates a profile, **F** searches the tree, **E** exports CSV, **B** toggles the tree and **J** toggles activity. Drag panel boundaries to resize them.

## Inspect a station file

Choose **File → Open SCL…** and select a local SCD, CID or ICD file. Select an IED and access point on the left, even if there is only one. Review logical devices, dataset members in document order, GOOSE controls, offline report hints and configuration warnings. An ICD may lack communication details. Import never contacts a device, resolves an external entity or changes a saved profile.

- For the simulator, open [goose-lab.scd](docs/goose-lab.scd), select **Bay / A1** and [start the GOOSE lab](#try-the-goose-lab). Check the member names in Trip, Position and Alarm. **Unload** removes the labels while monitoring continues.
- For the [local IED](#try-a-local-ied), open [loopback.cid](docs/loopback.cid) and select **Synthetic / Test**. Compare **Reports** against the live block settings and member order. The live connection determines the available targets.

The app holds one file in memory. **Replace SCL…** clears the selection on success. A failed import keeps the previous catalog and selection. Closing the app discards the catalog, file path and selection. The reader accepts UTF-8 XML in the IEC 61850 SCL namespace, up to 16 MiB, 200,000 elements and 64 levels. DTDs are rejected. This is a viewer with a limited SCL profile. It does not edit files, validate the full schema or expand all type templates.

## Monitor MMS reports

1. Connect to the [local IED](#try-a-local-ied). Leave polling on. Open **Reports → Discover blocks**. Selecting a block reads its current settings and ordered dataset directory. Discovery, refresh, inspection and cancelling the review make no writes. SCL is optional.
2. Select `SyntheticLD0/GGIO1.RP.Events01` (unbuffered, RptID `Live`). Check that the block is free and the dataset is `SyntheticLD0/GGIO1$Events`. Choose **Review start…**, verify the profile, host, block and writes, then **Reserve and start**.
3. Watch the incoming changes to `Values.mag`. The fixture also lists `Values.flag` in its directory. An omitted member has no new sample. Check the receipt time, device time, sequence and inclusion reason. A dash means the field was absent. Switching tabs keeps polling and report delivery active.
4. Choose **Stop monitor** and check the cleanup status. Select `SyntheticLD0/GGIO1.BR.Buffered01` (buffered, RptID `Buffered`). Review and confirm again. Buffered entries can arrive immediately, including entries from before you started monitoring. Inspect the entry ID and overflow flag when supplied. The block snapshot also shows its entry time.
5. Stop before switching blocks or leaving the lab. **File → Export CSV** from Reports writes one row per included member, grouped by event ID. Retained events remain available after Stop or disconnect until the app closes or the history limit is reached.

### Report writes and recovery

Start only if you have permission to reserve and enable the selected block on a trusted IED. The app rechecks the live directory and settings, requests a reservation and verifies ownership before enabling. It monitors one block on the current MMS association. The only permitted MMS writes are listed below in normal order.

| Block | Start after desktop confirmation | Stop while ownership remains verified |
| --- | --- | --- |
| Unbuffered (URCB) | `Resv = true`, then `RptEna = true` | `RptEna = false`, then `Resv = false` |
| Buffered (BRCB) | `ResvTms = 30` seconds, then `RptEna = true` | `RptEna = false`, then `ResvTms = 0` |

Enabled, reserved or preassigned blocks are unavailable. The app needs a readable Owner, a verifiable IPv4 owner after reservation and, for a BRCB, a readable `ResvTms` that accepts the requested duration. Vendor-specific ownership formats, address translation, missing fields or denied access can prevent monitoring. There is no takeover, general write API, trigger or dataset edit, general interrogation, purge, EntryID write or replay request.

**If cleanup is uncertain**, record the profile and block. When you stop, disconnect or quit, the app attempts cleanup with a short timeout. It undoes only the operations it confirmed on that association. A timeout, access denial or lost connection may leave the block in use. Reconnect to the same saved profile and endpoint for a read-only recheck in this session. Inspect the block again and verify it is disabled, unreserved and owner-free before a new start. If ownership is unclear, ask the IED administrator to check it. Never clear another client's reservation. After restarting the app, inspect manually. The app never restarts monitoring or retries cleanup writes on a new connection.

Discovery is limited to 512 name pages and 1,024 blocks. The monitor supports named live datasets of up to 512 members. The callback queue and event history each hold up to 512 reports or 4,096 included members, whichever comes first. Each rendered value is limited to 2,048 bytes. Local drops include malformed or oversized reports, queue overflow and history eviction. **Overflow** is the server's separate buffer indicator. Segments appear individually as incomplete reports. Missing dataset or revision fields suppress names for that event. A conflicting dataset, revision, size or member reference suppresses names until you stop, inspect again and start a new subscription.

## Try the GOOSE lab

Preview the [Lab Simulator](docs/goose-lab.png) and [passive monitor](docs/goose-monitor.png).

Open **GOOSE → Lab Simulator** on Linux, macOS or Windows. No profile, IED, capture driver, helper or network connection is required. The lab creates Ethernet frames in memory and passes them through the same decoder as live capture. Its simulated device clock starts at 2025-01-01 UTC.

1. Select a stream to inspect its control block, dataset, decoded values, flags and timestamps. Filter by control block, decimal VLAN ID or APPID such as `0x1001` or `4097`.
2. Press **Change state** to toggle the selected value, increment `stNum` and reset `sqNum`. Retransmissions arrive every 500 ms. **Sequence gap** skips one sequence number and records an event.
3. Press **Pause stream** and wait for the 1,500 ms time allowed to live (TTL) to expire. **Resume stream** records recovery. **Reset** restarts all three streams with new IDs and clears the counters and events.
4. **Stop** freezes the latest data. Use **CSV** in the activity panel to export up to 1,000 retained GOOSE events. Starting a new source clears that history. Switching to MMS leaves monitoring active.

With an [SCL selection](#inspect-a-station-file), labels require a unique matching control and dataset, matching `confRev` and top-level count, and resolved members. The inspector checks GoID and supplied destination MAC, network APPID, VLAN and priority. Textual `GSEControl` attribute `appID` identifies the GoID. Network APPID is hexadecimal in SCL. A VLAN 0 tag differs from untagged traffic. A mismatch leaves the indexes and raw values visible with a diagnostic. Whole objects keep a single top-level label. A match does not authenticate the publisher.

## Listen to GOOSE

Use an authorized Ethernet lab interface and run the desktop as your regular user. The app leaves capture permissions unchanged.

- **Windows** uses [Npcap](https://npcap.com/#download) for live capture only. The MSI neither bundles nor installs Npcap. Review its [license](https://npcap.com/license) and install it separately. In **GOOSE**, refresh the interface list after installation. Hover over an adapter in the dropdown to see its device ID. The app loads Npcap when you press **Start**. If Npcap restricts capture to administrators, its helper may display a UAC prompt. Some network drivers strip VLAN tags before capture.

- **macOS** uses Apple’s built-in `libpcap` directly. GOOSE capture requires no Wireshark, `dumpcap` or Homebrew installation. If capture reports a permission error, ask your administrator to grant your account access to the Berkeley Packet Filter devices (`/dev/bpf*`) under your site’s capture policy. Local Network permission alone does not grant BPF access. After a group membership change, log out and back in.
- **Linux** launches Wireshark’s `dumpcap` from `PATH` in its default promiscuous receive mode and reads a private pipe. Install it on the host even for AppImage builds. On Ubuntu 24.04, run `sudo apt install wireshark-common`. Have your administrator configure Wireshark’s non-root capture permissions for your account. If startup fails, check `dumpcap --version` and your capture permissions.

Open **GOOSE**, choose a specific Ethernet interface and press **Start**. The monitor requests only GOOSE frames (EtherType `0x88b8`, untagged or with one 802.1Q tag). It saves no packet capture and cannot publish GOOSE. **Stop** ends capture. If the monitor stays empty, check the adapter’s link, the selected interface, multicast forwarding and switch mirroring. On macOS, use `networksetup -listallhardwareports` to match a physical Ethernet adapter to its device name. The listed `en<number>` interfaces may include Wi-Fi.

The monitor tracks up to 256 streams by source and destination MAC, VLAN ID, APPID and control block. Health uses elapsed time since receipt by the app. Capture buffering and host scheduling can affect TTL and sequence diagnostics. **Dropped** counts local queue overflow (256 frames), excluding kernel and upstream loss. The event log records state and configuration changes, gaps, duplicates, out-of-order frames, expiry and recovery.

The decoder accepts Ethernet frames up to 1,518 bytes without FCS, definite-length BER, printable ASCII references up to 129 bytes and nonempty datasets up to 256 nodes and eight nesting levels. Supported values include arrays, structures, Boolean, signed and unsigned integers encoded in up to eight bytes, 32/64-bit floats, bit strings up to 4,096 bits, nonempty octet strings, visible strings, binary time and UTC time. Unsupported or incomplete frames count as malformed. Routed GOOSE, stacked VLAN tags and signed extensions are outside this profile.

## Connect an MCP client

Start the desktop and switch **MCP** on in the toolbar. Create a profile if you want to inspect MMS devices. Configure a trusted stdio client to launch the same binary as the same OS user. Replace the example path with the absolute path to your build.

```json
{
  "mcpServers": {
    "energy-protocol-studio": {
      "command": "/absolute/path/to/target/release/energy-protocol-studio",
      "args": ["mcp"]
    }
  }
}
```

For the Windows MSI, use `"command": "C:\\Program Files\\Energy Protocol Studio\\energy-protocol-studio.exe"` with the same `"args": ["mcp"]`.

For a Linux or macOS package, set `command` to `/usr/bin/energy-protocol-studio`, the absolute path to the executable AppImage, or `/Applications/Energy Protocol Studio.app/Contents/MacOS/energy-protocol-studio`. When running an AppImage without FUSE, use `"args": ["--appimage-extract-and-run", "mcp"]`.

The `mcp` subcommand relays MCP over stdio to the running app. It exits with a diagnostic on stderr when the desktop endpoint is unavailable. There is no independent device session in the relay. If your client starts before MCP is enabled, restart the client connection.

| Tool | Arguments and result |
| --- | --- |
| `list_profiles` | List saved profile IDs, endpoints and timing settings. |
| `get_status` | Return the active profile ID, connection state, polling state, watch count and session generation. |
| `connect`, `disconnect` | Pass `{"id":"<saved profile ID>"}` to connect. Disconnect takes no arguments. |
| `iec61850_browse` | Pass `{}` for logical devices or `{"domain":"SyntheticLD0"}` for raw MMS names. While `more` is true, pass the returned `after` cursor with the same domain. |
| `iec61850_read` | Pass `{"reference":"SyntheticLD0/GGIO1.Values.mag","fc":"MX"}` to read a sample. Values are strings with an explicit `kind` to preserve precision. |
| `watch_add`, `watch_remove` | Use the same point arguments as a read. Changes are saved to the active profile. |
| `watch_list` | List watch points and latest samples. |
| `watch_start`, `watch_stop` | Start or pause polling. Both take no arguments. |
| `get_samples`, `get_activity_log` | Return retained samples or activity in chronological order. |
| `goose_get_status`, `goose_get_statistics`, `goose_simulator_status` | Inspect source, monitor counters or lab status. No arguments. |
| `goose_list_streams`, `goose_get_events` | Page through streams or retained events. |
| `goose_get_stream`, `goose_get_dataset` | Pass a numeric `stream_id` from `goose_list_streams`, for example `{"stream_id":1}`. Each dataset page includes aligned `labels` and `mapping` diagnostics. |
| `scl_get_catalog` | Page through the loaded access points and diagnostics. Check `generation` and `selected`. |
| `scl_get_access_point`, `scl_get_dataset` | Pass `generation` and the zero-based `access_point` index. To read ordered members, pass the dataset's `index` as `dataset`. |
| `reports_list_blocks`, `reports_get_status` | List references last discovered in the desktop, or pass `{}` for monitoring state, cleanup warning, identifiers and counts. |
| `reports_get_block` | Pass `inspection_id` and an inspected or active `reference` from report status. Read the snapshot, SCL comparison and paginated directory. |
| `reports_get_events` | List retained events oldest first. Use `event_id` and `member_offset` to page through an event's included members, ten at a time. |

GOOSE, SCL and report tools are read-only. Only the desktop can open or select SCL data, choose an interface, change the lab, discover and inspect live RCBs, start or stop monitoring, or export events. Refresh stream IDs after a new start or reset and refresh catalog or inspection IDs after changes.

`list_profiles`, `watch_list`, `get_samples`, `get_activity_log` and the paginated GOOSE, SCL and report tools accept `offset` (default 0) and `limit` (default 50, clamped to 1–100). Follow `next_offset` while present. The underlying collections can change between requests. Read `structuredContent` and check `isError` on tool results.

MCP clients can connect to saved profiles, change watches, start polling, disconnect the desktop and read retained data. Connect and disconnect are blocked during subscription startup, monitoring and cleanup. Clients cannot create profiles, choose arbitrary hosts, open paths or write to devices. Only enable MCP for trusted local clients. The server listens on an ephemeral `127.0.0.1` port and authenticates both endpoints using a fresh secret in `mcp.json`. Unix uses mode `0600`. Windows uses a protected access control list granting access only to the current user. Processes with access to that file can act as clients. Disabling MCP closes sockets and removes discovery. Use the **MCP** activity tab to review requests.

## Storage and limitations

- IEC 61850 profiles and watch points are stored in `profiles.json` in the configuration directory. Linux uses `$XDG_CONFIG_HOME/energyprotocolstudio` or `~/.config/energyprotocolstudio`. macOS uses `~/Library/Application Support/org.EnergyProtocolStudio.EnergyProtocolStudio`. Windows uses `%LOCALAPPDATA%\EnergyProtocolStudio\EnergyProtocolStudio\config`. To override the directory, set `EPT_CONFIG_DIR` to the same absolute path for the desktop and the MCP relay. The app locks the profile store to one desktop instance.
- The running session retains the last 10,000 samples and 500 activity entries in memory across connections. CSV contains retained samples with profile IDs, UTC observation and device times, raw timestamp bytes, value types, quality and diagnostics. Import long integers as text in spreadsheets to preserve precision.
- The client supports one plain MMS association over TCP at a time. Use an authorized, trusted test network. The MMS client has no TLS, power-system controls, GOOSE publishing, sampled values or file transfer. The client excludes the control functional constraint `CO` because reading a select-before-operate object may initiate a selection. MMS writes are limited to the [report policy](#report-writes-and-recovery).
- SNMP settings, credentials, local MIBs, up to 256 watch points and 256 traffic entries stay in memory. Disconnecting stops polling and clears readings and traffic. Watch OIDs survive reconnects to the same host and port. Select local MIBs and their imports together (64 files, 8 MiB total, 50,000 nodes). Walks stop at the selected row limit (10,000 maximum) or 16 MiB of responses. The independent listener keeps active alarms, local acknowledgments and history in memory. Starting a different sender replaces them once listening succeeds. Only the SNMPv3 listener engine ID and boots counter persist with a checksum in `snmp-listener.engine`. SNMP has no SET or MCP access.
- PROFINET keeps up to 256 streams, 256 watch points across all streams, 256 recent frames, one pinned frame, 10,000 samples and 1,000 events in memory. Switching workspaces leaves the session running. The app never restores files, layouts or virtual settings on launch. MCP has no PROFINET access.
- MQTT settings, credentials, watches and traffic stay in memory. Stopping the broker discards its sessions, queues and retained messages. Traffic keeps at most 1,000 rows within 16 MiB. The topic tree shows received messages for the selected role and session still in that history. Check the dropped and evicted counters for gaps. The client supports up to 256 subscriptions and 256 watches. The maximum publication payload is 1 MiB and the Will limit is 65,535 bytes. MCP has no MQTT access.
- Modbus uses one independent desktop connection. The last 500 exchanges are retained in memory. MCP has no access to Modbus operations or traffic.
- EtherNet/IP uses one independent desktop session, with up to 256 watch entries and 256 recent frames in memory. The client supports direct IPv4 reads and frames up to 4,096 bytes. It has no device writes, arbitrary requests, Class 1 cyclic I/O, routing, Logix symbolic tags, EDS import, CIP Security or MCP access.
- BACnet uses one independent desktop session. Switching protocols keeps polling active. The session retains up to 256 watch entries and 256 recent frames in memory. Reconnecting clears the session. MCP has no access to BACnet.
- MMS reads target ordinary data attributes. Scalar values, strings, bit strings, quality and UTC time are supported. Aggregate objects can return an unsupported-type diagnostic. The engine probes for companion quality and time attributes, so the data and metadata may come from separate requests. Polling is sequential and can fall behind the configured interval on a slow device. Disconnected values are stale.

## Check privacy before committing

Enable the repository hooks in each clone. They require Git and Python 3.9 or newer (`python3` or `python`). First check `git config --show-origin --get core.hooksPath` and inspect the directory printed by `git rev-parse --git-path hooks`. If you already use hooks, integrate the two checks into them to preserve their behavior. Otherwise, enable both hooks from the repository root.

```sh
git config --local core.hooksPath .githooks
```

The hooks check the entire Git index, including filenames and binary content, both Git identities and the proposed commit message. Use your GitHub noreply email. Built-in checks cover common home directory paths, private key headers, tokens, credentials in URLs and sensitive filenames. For additional matches, create a UTF-8 file at the path printed by `git rev-parse --git-path privacy-terms`, outside the working tree. Add one case-insensitive literal per line. Keep this file private and out of Git.

Run `python3 scripts/check_privacy.py --history` in a full clone before pushing. It checks every commit reachable from HEAD, including removed content, messages and identities, plus the current branch and tags pointing at HEAD. Run `python3 scripts/test_privacy.py` to test the scanner and hooks in temporary repositories.

Diagnostics omit filenames and matching text. To locate a flagged blob privately, match its abbreviated ID against `git ls-files --stage` for staged files or `git rev-list --objects HEAD` for history. Use `git log --find-object=<full-id>` to find the commits that added or removed it. Keep that output local.

Desktop CI checks history before building or releasing. The optional repository secret `EPT_PRIVACY_TERMS` accepts the same multiline format and is passed only to the scan on default branch pushes. Pull requests, other branches and tags use the built-in checks. CI runs after upload and local hooks can be bypassed. Review outgoing changes and refs, images, binary metadata and release archives manually as described in [AGENTS.md](AGENTS.md). The scanner cannot recognize every sensitive value or read text in pixels.

## Architecture and validation

The desktop launcher in `apps/energy-protocol-studio` selects either the GUI or the stdio relay. `crates/ui-egui` uses eframe, egui and wgpu. `crates/mcp` uses the Rust MCP SDK and Tokio. Both front ends share `crates/engine`, which owns profiles, history, activity and independent MMS and GOOSE workers. An MMS request can run while GOOSE monitoring continues. Live capture and the simulator feed the same bounded frame decoder. `crates/iec61850` wraps the C++17 adapter in `native` through CXX. CMake builds the pinned C library. The IEC 61850 test fixture is feature gated.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features
```

`crates/engine/src/snmp` uses separate manager and listener workers. Run `cargo test --locked -p engine snmp` for MIB parsing, manager operations and alarm state. Run `cargo test --locked -p engine --test snmp_listener --test snmp_sim` for loopback Traps and Informs, all three SNMPv3 security levels, rejection and overload handling, persistent engine state and alarms during polling.

`crates/engine/src/mqtt` runs Eclipse Paho on a client worker and the mqtt5 broker on an independent Tokio runtime. Run `cargo test --locked -p engine --test mqtt` for loopback integration checks including OpenSSL-generated TLS fixtures. Run `cargo test --locked -p ui-egui mqtt` for desktop confirmation, watch and history checks.

`crates/engine/src/ethernetip` uses Rust sockets for UDP ListIdentity discovery and TCP session registration, SendRRData and unregistration. A dedicated worker handles one explicit request at a time. Run `cargo test --locked -p engine --lib ethernetip` for wire fixtures and typed decoding and `cargo test --locked -p engine --test ethernetip` for loopback tests. The broadcast test requires an isolated Linux network namespace and is skipped by default.

For the Linux EtherNet/IP interoperability test, run [`./scripts/test-opener.sh`](scripts/test-opener.sh) as a regular user. It requires the [build tools](#build-and-run), GCC, Python 3, `iproute2`, `util-linux` and support for unprivileged user, PID and network namespaces. The script fetches a pinned OpENer revision from GitHub and builds its POSIX sample in a temporary directory. If it cannot isolate the adapter and client on loopback, it stops.

The client discovers `127.0.0.1:44818`, registers a session and reads the product name. After an unsupported attribute returns CIP status `0x14`, it reads all 32 bytes of Assembly 100 on the same session and unregisters. Normal Cargo tests skip this check. Linux CI uses `--sudo-netns` for namespace setup and drops privileges before launching either program. Release packages exclude OpENer.

`crates/bacnet` wraps the portable bacnet-stack codecs and MS/TP state machines through CMake and CXX. Rust owns the UDP and serial ports. A dedicated engine worker runs one confirmed transaction at a time. For wire and [simulator](#try-the-local-bacnet-simulator) tests, run `cargo test --locked -p bacnet` and `cargo test --locked -p engine --test bacnet`. The tests start their own peers.

The [Modbus walkthrough](#try-the-local-modbus-simulator) covers TCP loopback and a virtual serial port on Unix, with a command to run just the Modbus integration tests.

The stdio integration test launches the CLI without a display and verifies shared desktop state against a real loopback MMS server.

For an optional macOS or Windows [capture test](#listen-to-goose), use an authorized Ethernet interface with an active GOOSE publisher. Run the test as your regular user. On macOS, replace `en5` with the adapter's device name.

```sh
EPT_GOOSE_INTERFACE=en5 cargo test --locked -p iec61850 --test goose_live -- --ignored
```

On Windows, use the full adapter ID shown in the GOOSE interface dropdown tooltip.

```powershell
$env:EPT_GOOSE_INTERFACE = '\Device\NPF_{...}'
cargo test --locked -p iec61850 --test goose_live -- --ignored
```

For an optional Linux capture test, run `./scripts/test-goose-lab.sh` as a regular user. It requires Python 3, `iproute2`, `util-linux`, `dumpcap` and a host that allows unprivileged user, mount and network namespaces with veth pairs. The script builds libiec61850's example publisher separately. It runs that publisher and the capture test on opposite ends of a temporary veth pair in a fresh namespace with no physical interfaces. It checks all four frames, SCL mismatch diagnostics during reload and helper shutdown. If namespaces are unavailable, the script fails without falling back to a host interface.

These checks do not establish protocol conformance or interoperability with a particular physical device.

## Prepare a release

Pushes to `main` upload test packages as [Desktop CI artifacts](https://github.com/lesterlo/Energy-Protocol-Studio/actions/workflows/ci.yml). To prepare a release, update the workspace version in `Cargo.toml` and refresh `Cargo.lock`. Push a matching `vX.Y.Z` tag on the release commit.

After tests and packaging pass on Ubuntu 24.04, macOS 15 Apple Silicon and Windows Server 2025 x64, GitHub Actions creates a **draft** release with the Debian package, AppImage, Apple Silicon DMG, Windows x64 MSI, source tarball and `SHA256SUMS`.

To reproduce the source packaging step for `v0.1.0`, check out the tag with its pinned submodules and run `bash scripts/package-source.sh 0.1.0` on Linux. The archive contains the tagged project, `BUILD_VERSION` and selected sources, build files, test inputs and licenses from both libraries. This excludes upstream demo keys and unrelated tests. The privacy scanner checks archive paths, metadata and contents before the tarball enters `dist/`. The history check covers the project and submodule references. It does not scan the separate upstream histories.

To rebuild an **unpublished** draft at the same commit, rerun its tag workflow. For a corrected commit, review the changes and push the updated tag only while the release remains a draft. CI checks that the tag still points to the build and that a single matching draft has exactly the six expected assets. It replaces the files, preserves the title and notes, and verifies the uploaded SHA-256 digests. For a published release, use a new version and tag.

Compare the draft's `SHA256SUMS` with the CI log, verify the downloaded files, and unpack and inspect every package and the source archive before publishing manually.

## License

The SNMP manager uses async-snmp and mib-rs under the [Apache License 2.0](packaging/licenses/Apache-2.0).

The MQTT client links Eclipse Paho Rust and C under the [Eclipse Distribution License](packaging/licenses/EDL-1.0). The embedded mqtt5 broker and vendored OpenSSL use the [Apache License 2.0](packaging/licenses/Apache-2.0). See the [packaging notices](packaging/NOTICE).

The BACnet client uses selected portable sources from [bacnet-stack 1.8.0](https://github.com/bacnet-stack/bacnet-stack/tree/2b3179bee7699482a88a0638dd4bf514213d5acc). See the [upstream licenses](third_party/bacnet-stack/license) and [packaging notices](packaging/NOTICE).

Energy Protocol Studio is distributed under the [GNU General Public License version 3](LICENSE) without warranty. The build links [libiec61850 v1.6.3](https://github.com/mz-automation/libiec61850/tree/852d5ec6b7b434e9c7ddd1869a1959482cbe41a8), pinned at `852d5ec6b7b434e9c7ddd1869a1959482cbe41a8` under `third_party/libiec61850`. See the upstream [copyright and licensing information](third_party/libiec61850/README.md) and [GPLv3 terms](third_party/libiec61850/COPYING). If you distribute binaries, retain applicable notices and provide the corresponding source and build files as required by the GPL.
