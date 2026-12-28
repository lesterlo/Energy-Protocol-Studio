#[path = "../examples/ethernetip_sim/device.rs"]
mod device;
use device::Mode;
use engine::ethernetip::{Config, Kind, LIMIT, PRESETS, Point, Session};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket},
    thread,
    time::{Duration, Instant},
};

const IMAGE: Point = Point {
    class: 4,
    instance: 100,
    attribute: 3,
    kind: Kind::DemoMeter,
};
const NAME: Point = Point {
    class: 1,
    instance: 1,
    attribute: 7,
    kind: Kind::ShortString,
};

fn wait(s: &mut Session, condition: impl Fn(&Session) -> bool) {
    let start = Instant::now();
    loop {
        s.tick();
        if condition(s) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "Worker stuck, last error {:?}",
            s.error
        );
        thread::sleep(Duration::from_millis(1));
    }
}

fn listen() -> (TcpListener, Config) {
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let config = Config {
        port: tcp.local_addr().unwrap().port(),
        timeout_ms: 1000,
        ..Config::default()
    };
    (tcp, config)
}

fn fixture(modes: Vec<Mode>) -> (Config, thread::JoinHandle<()>) {
    let (tcp, config) = listen();
    let server = thread::spawn(move || {
        for mode in modes {
            device::serve(tcp.accept().unwrap().0, mode).unwrap();
        }
    });
    (config, server)
}

fn open(s: &mut Session, c: Config) {
    s.connect(c).unwrap();
    wait(s, |s| !s.busy());
    assert!(s.connected(), "{:?}", s.error);
}

fn read(s: &mut Session, p: Point) {
    s.read(p).unwrap();
    assert!(s.read(p).is_err());
    wait(s, |s| !s.busy());
}

fn close(s: &mut Session) {
    s.disconnect();
    wait(s, |s| !s.active());
    assert!(!s.polling() && !s.connected() && s.sample.is_none());
}

fn discovery(broadcast: bool) {
    let bind = if broadcast {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    let udp = UdpSocket::bind((bind, 0)).unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let config = Config {
        port: udp.local_addr().unwrap().port(),
        bind: Ipv4Addr::LOCALHOST,
        ..Config::default()
    };
    let listener = thread::spawn(move || device::announce(&udp).unwrap());
    let mut s = Session::default();
    s.discover(config, broadcast).unwrap();
    assert!(s.connect(config).is_err());
    wait(&mut s, |s| !s.active());
    listener.join().unwrap();
    assert_eq!(s.error, None);
    assert_eq!(s.devices.len(), 1);
    assert_eq!(s.devices[0].name, "EPT Loopback");
    assert_eq!(s.devices[0].address.port(), config.port);
    assert_eq!(*s.devices[0].address.ip(), Ipv4Addr::LOCALHOST);
    assert_eq!(s.traffic.len(), 2);
    assert!(s.traffic.iter().all(|f| f.udp && f.bytes[0] == 0x63));
    assert_eq!(s.traffic[0].peer.ip().is_broadcast(), broadcast);
    assert_eq!(s.traffic[0].bytes[12..14], [0; 2]);
}

#[test]
fn directed_discovery_only() {
    discovery(false);
}

#[cfg(target_os = "linux")]
fn require_isolated_loopback() {
    let net = std::fs::read_to_string("/proc/net/dev").unwrap();
    assert!(
        net.lines()
            .skip(2)
            .map(|l| l.split(':').next().unwrap().trim())
            .eq(["lo"]),
        "Run inside an isolated network namespace with only loopback"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires isolated Linux network namespace with only lo and broadcast route"]
fn isolated_broadcast() {
    require_isolated_loopback();
    discovery(true);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run scripts/test-opener.sh with the upstream OpENer adapter"]
fn opener_interop() {
    require_isolated_loopback();
    let config = Config {
        bind: Ipv4Addr::LOCALHOST,
        ..Config::default()
    };
    let mut s = Session::default();
    s.discover(config, false).unwrap();
    wait(&mut s, |s| !s.active());
    assert_eq!(s.error, None);
    let [device] = s.devices.as_slice() else {
        panic!("Expected one OpENer adapter");
    };
    assert_eq!(*device.address.ip(), Ipv4Addr::LOCALHOST);
    assert_eq!(device.address.port(), 44818);
    assert_eq!(device.name, "OpENer PC");
    assert_eq!(
        (device.vendor, device.device_type, device.product_code),
        (1, 12, 65001)
    );

    open(&mut s, config);
    let session = s.session_id.unwrap();
    assert_ne!(session, 0);
    read(&mut s, NAME);
    assert_eq!(s.error, None);
    assert_eq!(s.sample.as_ref().unwrap().value, s.devices[0].name);

    // This sample implements Identity attributes 1–7, but not State (8).
    read(
        &mut s,
        Point {
            attribute: 8,
            kind: Kind::Usint,
            ..NAME
        },
    );
    assert!(s.sample.is_none() && s.connected());
    assert_eq!(
        s.error.as_deref(),
        Some("CIP status 0x14 (Attribute not supported)")
    );

    // The same registered session must still be usable after a CIP rejection.
    read(
        &mut s,
        Point {
            attribute: 4,
            kind: Kind::Uint,
            ..IMAGE
        },
    );
    assert_eq!(s.error, None);
    assert_eq!(s.sample.as_ref().unwrap().value, "32");
    read(
        &mut s,
        Point {
            kind: Kind::Raw,
            ..IMAGE
        },
    );
    assert_eq!(s.error, None);
    assert_eq!(s.sample.as_ref().unwrap().raw, [0; 32]);
    assert_eq!(s.session_id, Some(session));

    close(&mut s);
    assert_eq!(s.error, None);
    assert_eq!(s.session_id, None);
    let last = s.traffic.back().unwrap();
    assert!(last.tx && !last.udp && last.error.is_none());
    assert_eq!(last.summary, "UnregisterSession");
}

#[test]
fn reject_wrong_peer_context_missing_device_and_cancel() {
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut config = Config {
        port: udp.local_addr().unwrap().port(),
        timeout_ms: 150,
        ..Config::default()
    };
    let mut s = Session::default();
    s.discover(config, false).unwrap();
    let mut request = [0; 24];
    udp.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let (_, peer) = udp.recv_from(&mut request).unwrap();
    let wrong = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    wrong.send_to(&request, peer).unwrap();
    request[14] ^= 1;
    udp.send_to(&request, peer).unwrap();
    wait(&mut s, |s| !s.active());
    assert!(s.devices.is_empty());
    for needle in ["peer", "context"] {
        assert!(
            s.traffic
                .iter()
                .any(|f| f.error.as_ref().is_some_and(|e| e.contains(needle)))
        );
    }
    s.discover(config, false).unwrap();
    wait(&mut s, |s| !s.active());
    assert!(s.error.as_ref().unwrap().contains("timed out"));
    config.timeout_ms = 60_000;
    s.discover(config, false).unwrap();
    s.cancel();
    wait(&mut s, |s| !s.active());
    assert_eq!(s.error, None);
}

#[test]
fn presets_watch_poll_bounds_and_read_only() {
    let (c, server) = fixture(vec![Mode::Normal]);
    let mut s = Session::default();
    open(&mut s, c);
    for (_, p) in PRESETS {
        read(&mut s, *p);
        assert_eq!(s.error, None, "{p:?}");
        if p.class == 4 && p.attribute == 4 {
            assert_eq!(s.sample.as_ref().unwrap().value, "24");
        }
    }
    read(
        &mut s,
        Point {
            kind: Kind::Udint,
            ..NAME
        },
    );
    let sample = s.sample.as_ref().unwrap();
    assert!(sample.decode_error.is_some() && sample.raw.ends_with(b"EPT Loopback"));
    assert!(s.start_poll(100).is_err());
    s.add(IMAGE, "Test".into()).unwrap();
    s.add(IMAGE, "Duplicate".into()).unwrap();
    assert_eq!(s.watch().len(), 1);
    assert!(s.start_poll(99).is_err());
    s.start_poll(100).unwrap();
    assert!(s.read(NAME).is_err() && s.refresh().is_err() && s.remove(IMAGE).is_err());
    wait(&mut s, |s| !s.busy());
    let first = s.watch()[0].last.as_ref().unwrap().clone();
    assert_eq!(first.measurements[0].value, Some(230.25)); // The raw Assembly preset read image zero.
    assert_eq!(s.watch()[0].quality(), "Good");
    assert_eq!(first.raw.len(), 24);
    assert_eq!(first.frame_id, s.traffic.back().unwrap().id);
    wait(&mut s, |s| {
        s.watch()[0].last.as_ref().unwrap().frame_id != first.frame_id
    });
    s.stop_poll();
    let next = s.watch()[0].last.as_ref().unwrap();
    for i in 0..4 {
        assert_ne!(next.measurements[i].value, first.measurements[i].value);
    }
    assert!(!s.polling());
    s.remove(IMAGE).unwrap();
    for instance in 1..=LIMIT as u32 {
        s.add(Point { instance, ..NAME }, String::new()).unwrap();
    }
    assert!(s.add(IMAGE, String::new()).is_err());
    for _ in 0..128 {
        read(&mut s, NAME);
    }
    close(&mut s);
    server.join().unwrap();
    assert_eq!(s.traffic.len(), LIMIT);
    assert_eq!(s.traffic.back().unwrap().bytes[0], 0x66);
    for f in s.traffic.iter().filter(|f| f.tx) {
        match f.bytes[0] {
            0x65 | 0x66 => {}
            0x6f => assert_eq!(f.bytes[40], 0x0e),
            _ => panic!("Unexpected request"),
        }
    }
}

#[test]
fn stale_on_error_manual_reconnect_idle_and_endpoint_isolation() {
    let (c, server) = fixture(vec![Mode::Normal, Mode::Unsupported, Mode::InvalidQuality]);
    let mut s = Session::default();
    open(&mut s, c);
    s.add(IMAGE, "Meter".into()).unwrap();
    s.start_poll(100).unwrap();
    wait(&mut s, |s| !s.busy());
    let first = s.watch()[0].last.as_ref().unwrap().frame_id;
    close(&mut s);
    open(&mut s, c);
    let n = s.traffic.len();
    thread::sleep(Duration::from_millis(300));
    s.tick();
    assert!(s.connected() && !s.polling());
    assert_eq!(s.traffic.len(), n);
    s.refresh().unwrap();
    wait(&mut s, |s| !s.busy());
    assert!(s.connected());
    assert_eq!(s.watch()[0].quality(), "Stale");
    assert_eq!(s.watch()[0].last.as_ref().unwrap().frame_id, first);
    assert!(s.watch()[0].error.as_ref().unwrap().contains("0x14"));
    read(&mut s, NAME);
    assert_eq!(s.sample.as_ref().unwrap().value, "EPT Loopback");
    close(&mut s);
    open(&mut s, c);
    s.refresh().unwrap();
    wait(&mut s, |s| !s.busy());
    assert_eq!(s.watch()[0].quality(), "Invalid");
    let sample = s.watch()[0].last.as_ref().unwrap();
    assert_eq!(sample.measurements[1].value, None);
    assert_eq!(sample.measurements[1].quality, 2);
    assert_eq!(sample.value, "3/4 valid");
    assert_ne!(sample.frame_id, first);
    let (other, second) = fixture(vec![Mode::Normal]);
    close(&mut s);
    server.join().unwrap();
    open(&mut s, other);
    assert!(s.watch().is_empty());
    close(&mut s);
    second.join().unwrap();
}

#[test]
fn ambiguous_response_disconnects_and_stops_polling() {
    for (mode, needle) in [
        (Mode::Timeout, "timed out"),
        (Mode::Malformed, "CPF"),
        (Mode::Disconnect, "closed"),
    ] {
        let (mut c, server) = fixture(vec![mode]);
        c.timeout_ms = 300;
        let mut s = Session::default();
        open(&mut s, c);
        s.add(IMAGE, String::new()).unwrap();
        s.start_poll(100).unwrap();
        wait(&mut s, |s| !s.active());
        assert!(!s.polling() && s.sample.is_none());
        assert_eq!(s.watch()[0].quality(), "Error");
        assert!(s.error.as_ref().unwrap().contains(needle));
        assert!(s.traffic.back().unwrap().error.is_some());
        server.join().unwrap();
    }
}

#[test]
fn cancel_or_drop_during_stall_closes_socket_promptly() {
    for cancel in [false, true] {
        let (mut c, server) = fixture(vec![Mode::Timeout]);
        c.timeout_ms = 60_000;
        let mut s = Session::default();
        open(&mut s, c);
        s.read(IMAGE).unwrap();
        wait(&mut s, |s| s.traffic.len() == 3);
        let start = Instant::now();
        if cancel {
            s.cancel();
            wait(&mut s, |s| !s.active());
            assert_eq!(s.error, None);
        }
        drop(s);
        while !server.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(5));
        }
        server.join().unwrap();
    }
}

fn register(listener: TcpListener) -> TcpStream {
    let mut tcp = listener.accept().unwrap().0;
    tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut packet = [0; 28];
    tcp.read_exact(&mut packet).unwrap();
    assert_eq!(&packet[..4], &[0x65, 0, 4, 0]);
    packet[4] = 7;
    tcp.write_all(&packet[..9]).unwrap();
    tcp.write_all(&packet[9..]).unwrap();
    tcp
}

#[test]
fn peer_fin_while_idle() {
    let (tcp, c) = listen();
    let server = thread::spawn(move || drop(register(tcp)));
    let mut s = Session::default();
    s.connect(c).unwrap();
    wait(&mut s, |s| !s.active());
    assert!(s.error.as_ref().unwrap().contains("closed"));
    server.join().unwrap();
}

#[test]
fn split_packets_rejected_then_stale_then_mismatch_closes() {
    let (tcp, c) = listen();
    let server = thread::spawn(move || {
        let mut stream = register(tcp);
        for i in 0..3 {
            let mut request = [0; 48];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(request[40..], [0x0e, 3, 0x20, 1, 0x24, 1, 0x30, 1]);
            let mut reply = request[..40].to_vec();
            reply[2] = 22;
            reply[38] = 6;
            reply.extend([0x8e, 0, 0, 0, 3, 0]);
            if i == 1 {
                reply[42..].copy_from_slice(&[0x14, 1, 0x34, 0x12]);
            }
            if i == 2 {
                reply[12] ^= 1;
            }
            stream.write_all(&reply[..25]).unwrap();
            stream.write_all(&reply[25..]).unwrap();
        }
    });
    let mut s = Session::default();
    let point = PRESETS[0].1;
    open(&mut s, c);
    s.add(point, String::new()).unwrap();
    read(&mut s, point);
    assert_eq!(s.sample.as_ref().unwrap().value, "3");
    s.refresh().unwrap();
    wait(&mut s, |s| !s.busy());
    assert!(s.connected() && s.sample.is_none());
    assert!(s.error.as_ref().unwrap().contains("0x1234"));
    assert_eq!(s.watch()[0].quality(), "Stale");
    assert_eq!(s.watch()[0].last.as_ref().unwrap().value, "3");
    read(&mut s, point);
    assert!(!s.connected());
    assert!(s.error.as_ref().unwrap().contains("context"));
    server.join().unwrap();
}
