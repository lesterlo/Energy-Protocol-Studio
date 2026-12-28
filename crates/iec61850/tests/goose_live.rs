//! Passive check with an independent GOOSE publisher on an authorized lab link.
#![cfg(any(target_os = "macos", windows))]

use iec61850::goose::{capture::Capture, decode};
use std::{
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires EPT_GOOSE_INTERFACE, capture permission and a live GOOSE publisher"]
fn receives_live_goose() {
    let interface = std::env::var("EPT_GOOSE_INTERFACE")
        .expect("set EPT_GOOSE_INTERFACE to the ID of a lab adapter");
    let mut capture = Capture::start(&interface).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "missing live GOOSE frame");
        if let Some((received, bytes)) = capture.try_frame().unwrap() {
            assert!(received <= Instant::now());
            decode(&bytes).unwrap();
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    capture.stop();
}

#[cfg(windows)]
#[test]
fn selecting_a_nonlocal_device_never_opens_capture() {
    let Err(error) = Capture::start("rpcap://example.invalid/eth0") else {
        panic!("accepted a nonlocal capture source");
    };
    let message = error.to_string();
    // A machine without Npcap should get installation guidance even during
    // enumeration. When it is installed, reject the name before driver access.
    assert!(
        message.contains("Install Npcap separately")
            || message.contains("Select an available Ethernet interface"),
        "{message}"
    );
}
