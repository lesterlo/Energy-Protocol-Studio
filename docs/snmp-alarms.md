# Synthetic meter alarm profile

Energy Protocol Studio by Lester Lo uses [EXAMPLE-METER-MIB](EXAMPLE-METER-MIB.mib)
to illustrate a read-only meter that originates alarms. This profile is for
interoperability tests. RFC 5612 reserves enterprise number 32473 for
documentation. A deployed product needs its own assigned namespace.

## Transport and security

The meter sends an SNMPv2-Trap-PDU or InformRequest-PDU over SNMPv2c or
SNMPv3 USM on UDP. The receiver normally listens on port 162. For a local
test, use `127.0.0.1:1162`. The meter answers ordinary reads on a separate
port (161, or 1161 in the simulator). Its notification source port may vary.
Bind a concrete receiver address, allow one sender IP, and check the source
before SNMP processing. Match the configured version and reject SNMPv1.

- On a trusted test network, match the SNMPv2c community exactly. Community
  strings travel in cleartext and provide no integrity protection.
- Prefer SNMPv3 `authPriv` with SHA-256 and AES-128. Match the configured
  username, security level and context name exactly, including case and an
  empty context. `authNoPriv` authenticates cleartext. `noAuthNoPriv` leaves
  identity and payload unverified. Source IP filtering alone cannot
  authenticate the meter.
- For a Trap, the meter is authoritative. Localize keys to its engine ID.
  Where the ID is unknown, allow bounded sender-engine discovery only for
  the permitted source and user. For an Inform, the receiver is authoritative.
  Localize its keys to its own engine ID and support USM discovery and time
  synchronization. The scoped context still describes the originating data.
- Preserve each authoritative engine ID and boots counter across restarts.
  Increment and durably store boots before use. Prevent concurrent writers
  and stop on corrupt state. Keep credentials out of engine state and logs.

## Wire format

Use the ordered prefix from RFC 3416 sections 4.2.6 and 4.2.7.

1. `sysUpTime.0` (`1.3.6.1.2.1.1.3.0`) is a TimeTicks value in hundredths
   of a second since initialization of the meter's management subsystem.
2. `snmpTrapOID.0` (`1.3.6.1.6.3.1.1.4.1.0`) is an OBJECT IDENTIFIER with
   value `EXAMPLE-METER-MIB::meterAlarm` (`1.3.6.1.4.1.32473.1.0.1`).
   The notification value has no additional instance suffix.

Append the eight required scalar instances in the order below. Each
suffix extends `1.3.6.1.4.1.32473.1.3`. Send each field once. The last two
fields are optional and follow the required fields in ascending order.
All ten fields have MAX-ACCESS `accessible-for-notify`. Only the original
measurement scalars are readable.

| Suffix | Object | SMIv2 type | Meaning and constraints |
| --- | --- | --- | --- |
| .1.0 | alarmCode | Integer32 | Stable condition code, 1 through 2147483647 |
| .2.0 | alarmOccurrenceId | DisplayString | 1–64 bytes, unique per meter across restarts |
| .3.0 | alarmResource | DisplayString | 1–64 bytes, stable affected resource |
| .4.0 | alarmSeverity | INTEGER | critical(1), major(2), minor(3), warning(4), information(5) |
| .5.0 | alarmState | INTEGER | raised(1), cleared(2) |
| .6.0 | alarmSequence | Unsigned32 | 1 through 4294967295, encoded with the Gauge32 application tag |
| .7.0 | alarmTimestamp | DateAndTime | 11 octets, event time in UTC, precision of 0.1 s |
| .8.0 | alarmMessage | DisplayString | 0–255 bytes, human-readable explanation |
| .9.0 | alarmMeasurement | Integer32 | Optional observed value scaled by code |
| .10.0 | alarmThreshold | Integer32 | Optional limit with the same units and scale |

Encode DisplayString as OCTET STRING using only printable ASCII bytes
`0x20` through `0x7e`. Preserve case and spaces. Encode DateAndTime as a
binary OCTET STRING per RFC 2579 with a two-byte big-endian year, month,
day, hour, minute, second, decisecond, then `2b 00 00` for +00:00.
For example, `07 ea 0c 1e 0e 00 00 00 2b 00 00` represents
`2026-12-30T14:00:00.0Z`. Record receiver arrival time separately.

## Occurrence lifecycle

Studio keys each occurrence by the originating meter's source IP and
occurrence ID. Use a separate source IP for each meter. Keep code and
resource constant within an occurrence. Never use the UDP source port,
SNMP request ID, USM engine clock, timestamp or message as an occurrence
identifier.

1. Send a complete `raised` snapshot with a fresh ID and sequence 1.
2. Repeat `raised` with a higher sequence for a change, such as a new
   severity or reading. Preserve the ID and sequence across meter restarts.
3. End the occurrence with a higher-sequence `cleared` snapshot that
   repeats its last severity. Clearing is terminal. Use a new ID for a
   recurrence. Never wrap a sequence within one occurrence.

Compare sequence numbers within the same occurrence. Accept gaps so a
lost UDP packet does not block later updates. An identical revision is a
duplicate. A different payload at the same sequence is a conflict. Ignore
older revisions for current state. A clear received first still closes
that ID. Retain closed IDs long enough to cover the retry and reordering
window. Never reopen a known closed ID on a late raise. Keep conflicting,
unknown or malformed events out of the active alarm set.

Studio compares each revision with the latest accepted snapshot. A change
of code or resource is a conflict at any sequence. A clear immediately
following a raise with a different severity is also a conflict. After a
sequence gap the collector cannot infer the missing severity, so it accepts
the clear and flags the gap. A new ID starting above sequence 1 or with a
clear also signals a gap. These checks use the alarm fields alone, so a
changed uptime or transport request ID cannot turn a retry into an update.

| Code | Condition | Unit per raw count | Example raise | Limit | Clear |
| --- | --- | --- | --- | --- | --- |
| 1001 | High RMS voltage on `input-A` | 0.1 V | 2535 (253.5 V) | 2500 (250.0 V) | 2470 (247.0 V) |
| 1002 | High RMS current on `input-B` | 0.01 A | 1040 (10.40 A) | 1000 (10.00 A) | 955 (9.55 A) |

A valid `meterAlarm` with another positive code still identifies a
condition. Display its raw values without inferring units. An unknown
notification OID goes to History only.

## Recognizing notifications from a loaded MIB

Load the sender's MIB before receiving notifications. Studio uses the
definition at the exact notification OID when each message arrives. Loading
a different MIB does not replay History. A known notification with no
supported lifecycle appears as **Notification**. A missing definition
appears as **Unknown**. The built-in synthetic profile above works without
a loaded MIB.

The [fictional weather station](../crates/engine/src/snmp/alarms/quality.mib)
illustrates the separate data quality convention. The revision field is
a notify-only scalar octet string of hexadecimal digits. Studio checks
its declared size and requires scalar instances in the declared order.
It recognizes individual words in the MIB descriptors.

| Example notification | Required fields | Effect |
|---|---|---|
| `labTest` | Revision | **Test** in History, no active alarm |
| `labAgentStarted` | Revision | **Notification** in History, reset uptime comparison for the same sender and revision object |
| `labQualityChange` | Revision, state | Track a warning for this sender IP and notification OID |

The quality descriptor must contain both “quality” and “change” or
“changed”. The second field must be a notify-only state scalar with exactly
two INTEGER labels. Studio reads their numbers from the MIB. An
`unavailable` state raises a warning, and `fresh` clears it. A new raise
after a clear starts a new local occurrence awaiting acknowledgment.
Other enumerations do not create warnings. A malformed instance of the
supported profile remains in History and cannot change the active set.

Quality events use the receiver's timestamp and a local occurrence
number. Studio orders them by the agent's `sysUpTime.0` in hundredths of
a second, allowing for counter wrap. A repeated state advances the last
seen uptime and preserves acknowledgment. Older states and conflicting
states at the same tick stay in History. A matching agent start allows
the next sample to establish a new uptime without clearing any warning
or acknowledgment. A lost or delayed start, or a gap of half the counter
range (about 249 days), can make ordering ambiguous. Verify the current
state directly in those cases.

## Delivery and retry

Prefer Informs for critical raises, their updates and all clears. Use
Traps for advisories where a missed event is tolerable. A lost clear can
leave a stale active alarm. Plan periodic reconciliation for real devices.

A Trap has no response. Local send success cannot confirm receipt. An
Inform expects a matching Response-PDU with the same request ID and echoed
bindings for success. Respond on the receiving socket to the original peer
and port. Reserve delivery capacity before sending a normal response.
Filtered inputs and full delivery queues receive no normal ACK. An
oversized reply may produce `tooBig` or a silent drop. Record local response send failures.

A normal ACK confirms protocol acceptance. It gives no guarantee of
durable storage, a valid alarm lifecycle transition, or operator action.
Handle retransmitted valid Informs individually at the protocol layer and
deduplicate their alarm revisions at the application layer.

For a bounded test policy, wait one second for the first response, then
retry twice with two- and four-second waits. Add jitter when many meters
share a receiver. Preserve the occurrence ID, sequence, timestamp and
payload on retries. Stop after a valid response or the retry budget.
Report persistent errors and review configuration before retrying a
rejected security profile or oversized payload.

## Studio behavior and limits

[Run the loopback demo](../README.md#receive-snmp-alarms) with the
listener ready before starting the simulator. It sends six Informs and
two Traps. The scripted warning and unknown OID are Traps. The voltage
raise, update, repeated update, older raise and both clears are Informs.
Each run uses fresh occurrence IDs and a disposable simulator engine.
The demo waits one second per request and allows two retries with a
fixed 250 ms delay. Ordinary meter reads remain available on port 1161.

**Acknowledge** marks a single active occurrence reviewed in Studio.
It sends no packet, changes no meter value and leaves the condition active.
The mark survives updates and is visible in the occurrence's history,
including the clear. Stopping the listener preserves the session view.
Starting another source successfully replaces that view. Closing the
application loses alarm data and local acknowledgments.

- The listener reserves at most 64 queued notifications, with at most
  256 application bindings plus the two prefix bindings each. Local drops
  exclude packets lost before reaching the socket. SNMPv3 sender-engine
  discovery for authenticated Traps is bounded to eight engine entries.
- Studio tracks up to 256 active occurrences and remembers 1,000 recently
  closed IDs. History retains up to 1,000 records within a 16 MiB estimated
  memory budget. History eviction leaves active occurrences intact. After
  a closed ID expires, a late raise may appear new. An active-limit failure
  can follow a successful Inform reply because alarm tracking follows queue
  admission. Treat gaps, overloads, drops and forgotten IDs as reasons to
  verify the meter's current state.
- The SNMPv3 listener locks `snmp-listener.engine` in the app configuration
  directory. It stores only a generated engine ID, boots counter and
  checksum. A locked or damaged file prevents startup. Stop competing
  listeners and investigate storage errors before restarting. Never roll
  back the boots counter or share a copy between active collectors.

## Interoperability checks

- Load the example MIB and resolve `meterAlarm`. Verify its eight OBJECTS
  entries in order and confirm the notification fields cannot be polled.
- On loopback, send one Trap and one Inform for each configured version.
  Confirm only the Inform receives a Response. Repeat a revision and
  deliver updates out of order, including a clear before a raise.
- Exercise wrong-peer, wrong-community, username, level and context
  mismatches. Check queue saturation, oversized replies, restarts and
  lock contention. Verify ordinary reads continue independently.
- Before deployment, review enterprise ownership, code definitions, units,
  severity mapping, occurrence ID durability, clock accuracy, retention,
  retry budgets, access controls and the handling of sensitive alarm text.
