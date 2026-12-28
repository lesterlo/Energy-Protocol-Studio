#![cfg(feature = "fixture")]

use iec61850::{Client, Fixture, Value};
use std::{
    net::TcpListener,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(2);

#[test]
fn browse_and_read() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut fixture = Fixture::start(port).unwrap();
    let mut client = Client::connect("localhost", port, TIMEOUT, TIMEOUT).unwrap();
    assert!(client.is_connected());
    assert!(
        client
            .domains(None)
            .unwrap()
            .names
            .iter()
            .any(|name| name == "SyntheticLD0")
    );
    let first = client.variables("SyntheticLarge", None).unwrap();
    assert!(first.more);
    let next = client
        .variables("SyntheticLarge", first.names.last().map(String::as_str))
        .unwrap();
    assert!(!next.more);
    assert_eq!(
        first
            .names
            .iter()
            .chain(&next.names)
            .filter(|name| name.contains("$point"))
            .collect::<std::collections::HashSet<_>>()
            .len(),
        300
    );
    for (name, value) in [
        ("mag", Value::Float32(12.25)),
        ("nested$f", Value::Float64(12.5)),
        ("count", Value::Integer(-9007199254740993)),
        ("unsignedCount", Value::Unsigned(4000000000)),
        ("flag", Value::Boolean(true)),
        ("q", Value::Quality(0)),
        ("bits", Value::BitString("1000000000000".into())),
        ("t", Value::UtcTime([0x65, 0x53, 0xf1, 0, 0x80, 0, 0, 0x8a])),
        ("text", Value::String("Loopback".into())),
    ] {
        assert_eq!(
            client
                .read("SyntheticLD0", &format!("GGIO1$MX$Values${name}"))
                .unwrap(),
            value
        );
    }
    fixture.update(42.0);
    assert_eq!(
        client.read("SyntheticLD0", "GGIO1$MX$Values$mag").unwrap(),
        Value::Float32(42.0)
    );
    assert!(client.read("SyntheticLD0", "GGIO1$MX$Values").is_err());
    assert!(
        client
            .read("SyntheticLD0", "GGIO1$MX$Values$missing")
            .is_err()
    );
    assert!(
        client
            .read("SyntheticLD0", "GGIO1$MX$Values$nested")
            .is_err()
    );
    for name in [
        "CSWI1$CO$Pos$SBO",
        "LLN0$BR$br01$RptEna",
        "CSWI1$co$Pos$SBO",
    ] {
        assert!(!iec61850::readable("SyntheticLD0", name));
        assert!(
            client
                .read("SyntheticLD0", name)
                .unwrap_err()
                .to_string()
                .contains("disabled")
        );
    }
    assert!(client.variables("", None).is_err());
    assert!(client.domains(Some("bad\0name")).is_err());
    assert!(client.read("SyntheticLD0", &"a".repeat(65)).is_err());
    assert_eq!(
        serde_json::to_value(Value::Integer(i64::MIN)).unwrap()["value"],
        i64::MIN.to_string()
    );
}

#[test]
fn unresponsive_peer_is_bounded() {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let start = Instant::now();
    assert!(
        Client::connect(
            "127.0.0.1",
            socket.local_addr().unwrap().port(),
            Duration::from_millis(150),
            TIMEOUT
        )
        .is_err()
    );
    assert!(start.elapsed() < TIMEOUT);
}

#[test]
fn cancelled_connection_drops_without_waiting_for_timeout() {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let cancel = iec61850::Cancellation::default();
    let token = cancel.clone();
    let port = socket.local_addr().unwrap().port();
    let connecting = std::thread::spawn(move || {
        Client::connect_cancellable("127.0.0.1", port, Duration::from_secs(5), TIMEOUT, token)
            .is_err()
    });
    std::thread::sleep(Duration::from_millis(50));
    let start = Instant::now();
    cancel.cancel();
    assert!(connecting.join().unwrap());
    assert!(start.elapsed() < TIMEOUT);
}

#[test]
fn discover_and_inspect_without_writing() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut fixture = Fixture::start(port).unwrap();
    let mut client = Client::connect("localhost", port, TIMEOUT, TIMEOUT).unwrap();
    let blocks = client.report_blocks().unwrap();
    assert_eq!(
        blocks,
        [
            "SyntheticLD0/GGIO1.BR.Buffered01",
            "SyntheticLD0/GGIO1.RP.Events01"
        ]
    );
    for name in &blocks {
        let block = client.inspect_block(name).unwrap();
        assert!(block.unavailable.is_none(), "{block:?}");
        assert_eq!(block.members.len(), 2);
        assert_eq!(block.conf_rev, 1);
        assert_eq!(block.reserved, (!block.buffered).then_some(false));
        assert_eq!(block.resv_tms, block.buffered.then_some(0));
    }
    for bad in [
        "LD/LN.CO.SBO",
        "LD/LN.RP.name.RptEna",
        "LD/LN.BR.a$GI",
        "LD/LN.BR.a\0b",
    ] {
        assert!(client.inspect_block(bad).is_err());
    }
    fixture.access_policy("read", 0);
    assert!(client.inspect_block(&blocks[0]).is_err());
    assert!(client.read("SyntheticLD0", "GGIO1$MX$Values$mag").is_ok());
    assert!(
        fixture
            .access()
            .iter()
            .all(|entry| entry.starts_with("read "))
    );
}

#[test]
fn refuses_preassignment_even_to_this_ip() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let fixture = Fixture::preassigned(port).unwrap();
    let mut client = Client::connect("127.0.0.1", port, TIMEOUT, TIMEOUT).unwrap();
    for name in client.report_blocks().unwrap() {
        let block = client.inspect_block(&name).unwrap();
        assert!(block.unavailable.is_some(), "{block:?}");
        assert!(client.start_reporting(&block).is_err());
    }
    assert!(
        fixture
            .access()
            .iter()
            .all(|entry| entry.starts_with("read "))
    );
}

#[test]
fn buffered_backlog_survives_enable_verification_and_reads() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut fixture = Fixture::start(port).unwrap();
    let mut client = Client::connect("127.0.0.1", port, TIMEOUT, TIMEOUT).unwrap();
    let block = client
        .inspect_block("SyntheticLD0/GGIO1.BR.Buffered01")
        .unwrap();
    // Leave enough time between changes for the server's 5 ms BufTm.
    // Slow hosts may coalesce changes, so check the sequence numbers
    // generated by the server instead of assuming one report per update.
    for n in 1..=140 {
        fixture.update(n as f32);
        std::thread::sleep(Duration::from_millis(20));
    }
    client.start_reporting(&block).unwrap();
    assert_eq!(
        client.read("SyntheticLD0", "GGIO1$MX$Values$mag").unwrap(),
        Value::Float32(140.0)
    );
    // Keep driving this association without draining, as the worker
    // does while waiting for an MMS response. Cover a whole burst even
    // when this machine completes the read before most of it arrives.
    for _ in 0..160 {
        assert!(client.is_connected());
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut batch = client.take_reports();
    assert_eq!(batch.dropped, 0);
    let start = Instant::now();
    while batch
        .reports
        .last()
        .is_none_or(|e| e.members[0].value != "140")
    {
        assert!(start.elapsed() < TIMEOUT);
        assert!(client.is_connected());
        let after = client.take_reports();
        assert_eq!(after.dropped, 0);
        batch.reports.extend(after.reports);
        std::thread::sleep(Duration::from_millis(1));
    }
    client.stop_reporting().unwrap();
    assert!(batch.reports.len() >= 100);
    for pair in batch.reports.windows(2) {
        assert_eq!(pair[0].sequence + 1, pair[1].sequence);
    }
}
