use engine::modbus::{Config, Event, Exchange, Reply, Request, Session, Transport};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

fn event(session: &mut Session) -> Event {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(e) = session.try_recv() {
            return e;
        }
        assert!(Instant::now() < deadline, "No Modbus event");
        thread::sleep(Duration::from_millis(1));
    }
}

fn exchange(session: &mut Session) -> Exchange {
    match event(session) {
        Event::Exchange(e) => e,
        other => panic!("Unexpected {other:?}"),
    }
}

fn connect(config: Config) -> Session {
    let mut session = Session::new();
    session.connect(config).unwrap();
    assert!(session.busy());
    match event(&mut session) {
        Event::Connected => {}
        other => panic!("Unexpected {other:?}"),
    }
    assert!(session.connected());
    session
}

fn tcp(timeout_ms: u32) -> (Session, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let session = connect(Config {
        transport: Transport::Tcp {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
        },
        unit: 7,
        timeout_ms,
    });
    let peer = listener.accept().unwrap().0;
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    (session, peer)
}

fn read() -> Request {
    Request::Read {
        fc: 3,
        address: 0,
        quantity: 2,
    }
}
fn write() -> Request {
    Request::Write {
        fc: 6,
        address: 1,
        values: vec![10],
    }
}
fn raw(fc: u8, expected_len: Option<usize>) -> Request {
    Request::Raw {
        fc,
        data: vec![0, 0, 0, 2],
        expected_len,
    }
}

fn check_request(peer: &mut impl Read, expected: &[u8]) {
    let mut frame = vec![0; expected.len()];
    peer.read_exact(&mut frame).unwrap();
    assert_eq!(frame, expected);
}

#[test]
fn tcp_matches_preview_and_accepts_split_mbap_and_payload() {
    let (mut session, mut peer) = tcp(1000);
    for (i, request) in [read(), raw(3, None)].into_iter().enumerate() {
        let id = i as u8 + 1;
        let expected = session.preview(&request).unwrap();
        assert_eq!(expected, [0, id, 0, 0, 0, 6, 7, 3, 0, 0, 0, 2]);
        session.send(request).unwrap();
        assert!(session.send(write()).is_err());
        check_request(&mut peer, &expected);
        let reply = [0, id, 0, 0, 0, 7, 7, 3, 4, 0, 10, 0, 20];
        for chunk in reply.chunks(3) {
            peer.write_all(chunk).unwrap();
            thread::sleep(Duration::from_millis(2));
        }
        let e = exchange(&mut session);
        assert_eq!(e.tx, expected);
        assert_eq!(e.rx, reply);
        assert_eq!(
            e.result,
            Ok(if id == 1 {
                Reply::Values(vec![10, 20])
            } else {
                Reply::Raw(vec![4, 0, 10, 0, 20])
            })
        );
    }
}

#[test]
fn tcp_rejects_bad_headers_or_echo_and_retires_connection() {
    for (offset, value, message) in [
        (1, 2, "transaction"),
        (3, 1, "protocol"),
        (5, 1, "length"),
        (5, 255, "length"),
        (6, 9, "unit"),
        (7, 5, "function"),
        (9, 2, "echo"),
    ] {
        let (mut session, mut peer) = tcp(1000);
        let mut reply = session.preview(&write()).unwrap();
        session.send(write()).unwrap();
        check_request(&mut peer, &reply);
        reply[offset] = value;
        peer.write_all(&reply).unwrap();
        let e = exchange(&mut session);
        assert!(e.result.unwrap_err().contains(message));
        assert!(session.send(write()).is_err());
        assert!(matches!(event(&mut session), Event::Disconnected(_)));
    }
}

#[test]
fn tcp_partial_timeout_does_not_repeat_write() {
    let (mut session, mut peer) = tcp(250);
    let frame = session.preview(&write()).unwrap();
    session.send(write()).unwrap();
    check_request(&mut peer, &frame);
    peer.write_all(&frame[..9]).unwrap();
    let e = exchange(&mut session);
    assert!(e.result.unwrap_err().contains("timed out"));
    assert_eq!(e.tx, frame);
    assert_eq!(e.rx, frame[..9]);
    assert!(matches!(event(&mut session), Event::Disconnected(_)));
    assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
}

#[test]
fn tcp_cancel_bounds_shutdown() {
    let (mut session, mut peer) = tcp(60_000);
    let frame = session.preview(&read()).unwrap();
    session.send(read()).unwrap();
    check_request(&mut peer, &frame);
    let now = Instant::now();
    session.disconnect();
    assert!(exchange(&mut session).result.is_err());
    assert!(matches!(event(&mut session), Event::Disconnected(None)));
    assert!(now.elapsed() < Duration::from_secs(1));
    assert!(!session.connected() && !session.busy());
}

#[test]
fn polls_only_reads_and_stops_after_exception() {
    let (mut session, mut peer) = tcp(1000);
    assert!(session.poll(write(), 100).is_err());
    assert!(session.poll(raw(3, None), 100).is_err());
    assert!(session.poll(read(), 99).is_err());
    session.poll(read(), 100).unwrap();
    check_request(&mut peer, &read().frame(7, Some(1)).unwrap());
    peer.write_all(&[0, 1, 0, 0, 0, 7, 7, 3, 4, 0, 10, 0, 20])
        .unwrap();
    assert!(exchange(&mut session).result.is_ok());
    assert!(session.send(write()).is_err());
    thread::sleep(Duration::from_millis(110));
    assert!(session.try_recv().is_none());
    check_request(&mut peer, &read().frame(7, Some(2)).unwrap());
    peer.write_all(&[0, 2, 0, 0, 0, 3, 7, 0x83, 2]).unwrap();
    assert!(
        exchange(&mut session)
            .result
            .unwrap_err()
            .contains("exception")
    );
    assert!(!session.polling() && session.connected());
    session.poll(read(), 100).unwrap();
    session.stop_poll();
    check_request(&mut peer, &read().frame(7, Some(3)).unwrap());
    peer.write_all(&[0, 3, 0, 0, 0, 7, 7, 3, 4, 0, 10, 0, 20])
        .unwrap();
    assert!(exchange(&mut session).result.is_ok());
    assert!(!session.polling());
}

#[cfg(unix)]
mod rtu {
    use super::*;
    use engine::modbus::Parity;
    use serialport::{SerialPort, TTYPort};

    fn pair() -> (Session, TTYPort) {
        let (mut peer, slave) = TTYPort::pair().unwrap();
        let path = slave.name().unwrap();
        drop(slave);
        peer.set_timeout(Duration::from_secs(2)).unwrap();
        let config = Config {
            transport: Transport::Rtu {
                path,
                baud: 9600,
                data_bits: 8,
                parity: Parity::None,
                stop_bits: 1,
            },
            unit: 7,
            timeout_ms: 1000,
        };
        (connect(config), peer)
    }

    fn reply(mut bytes: Vec<u8>) -> Vec<u8> {
        bytes.extend(
            crc::Crc::<u16>::new(&crc::CRC_16_MODBUS)
                .checksum(&bytes)
                .to_le_bytes(),
        );
        bytes
    }

    #[test]
    fn serial_split_typed_and_opaque_frames() {
        let (mut session, mut peer) = pair();
        for (request, data, expected, split) in [
            (
                read(),
                vec![7, 3, 4, 0, 10, 0, 20],
                Reply::Values(vec![10, 20]),
                true,
            ),
            (
                raw(65, Some(6)),
                vec![7, 65, 1, 2],
                Reply::Raw(vec![1, 2]),
                true,
            ),
            (
                raw(66, None),
                vec![7, 66, 3, 4],
                Reply::Raw(vec![3, 4]),
                false,
            ),
            (write(), vec![7, 6, 0, 1, 0, 10], Reply::Written, false),
        ] {
            let tx = session.preview(&request).unwrap();
            session.send(request).unwrap();
            check_request(&mut peer, &tx);
            let rx = reply(data);
            if split {
                peer.write_all(&rx[..2]).unwrap();
                thread::sleep(Duration::from_millis(35));
                peer.write_all(&rx[2..]).unwrap();
            } else {
                peer.write_all(&rx).unwrap();
            }
            let e = exchange(&mut session);
            assert_eq!(e.result, Ok(expected));
            assert_eq!(e.tx, tx);
            assert_eq!(e.rx, rx);
        }
    }

    #[test]
    fn serial_bad_crc_unit_length_and_exception() {
        for (unit, bad_crc, fc, length, message) in [
            (7, true, 65, 5, "CRC"),
            (8, false, 65, 5, "unit"),
            (7, false, 65, 4, "length"),
            (7, false, 193, 12, "exception"),
        ] {
            let (mut session, mut peer) = pair();
            let request = raw(65, Some(length));
            let tx = session.preview(&request).unwrap();
            session.send(request).unwrap();
            check_request(&mut peer, &tx);
            let mut bytes = reply(vec![unit, fc, 2]);
            if bad_crc {
                bytes[4] ^= 1;
            }
            peer.write_all(&bytes).unwrap();
            let e = exchange(&mut session);
            assert!(e.result.unwrap_err().contains(message));
            assert_eq!(session.connected(), message == "exception");
        }
    }
}

#[test]
fn validate_settings_before_opening() {
    let mut config = Config {
        transport: Transport::Rtu {
            path: "/dev/ttyUSB0".into(),
            baud: 9600,
            data_bits: 8,
            parity: engine::modbus::Parity::Even,
            stop_bits: 1,
        },
        unit: 0,
        timeout_ms: 3000,
    };
    assert!(config.validate().is_err());
    config.unit = 248;
    assert!(config.validate().is_err());
    config.unit = 1;
    config.validate().unwrap();
    config.transport = Transport::Tcp {
        host: "localhost".into(),
        port: 502,
    };
    config.unit = 255;
    config.validate().unwrap();
    for ms in [0, 60_001] {
        config.timeout_ms = ms;
        assert!(config.validate().is_err());
    }
    for n in [3, 257] {
        assert!(raw(3, Some(n)).validate().is_err());
    }
}

#[path = "../examples/modbus_sim/device.rs"]
mod simulator;

fn assert_response(session: &mut Session, request: Request, expected: Reply) {
    session.send(request).unwrap();
    let e = exchange(session);
    assert_eq!(e.result, Ok(expected), "request {:?}", e.request);
}

fn exercise_template(session: &mut Session, payload_offset: usize) {
    use engine::modbus::template::{Group, Template};
    let template = Template::parse(include_bytes!("../examples/modbus_sim/profile.json")).unwrap();
    let groups = template
        .groups(&(0..template.points.len()).collect::<Vec<_>>())
        .unwrap();
    assert_eq!(groups.len(), 4);
    for request in [write(), raw(3, None)] {
        let dangerous = Group {
            request,
            indices: vec![1],
        };
        assert!(
            session
                .probe(vec![groups[0].clone(), dangerous], None)
                .is_err()
        );
        assert!(!session.busy());
    }
    let bad = Group {
        request: Request::Read {
            fc: 3,
            address: 256,
            quantity: 1,
        },
        indices: vec![0],
    };
    let mut sequence = groups.clone();
    sequence.insert(0, bad);
    session.probe(sequence, None).unwrap();
    assert!(session.probing());
    assert!(!session.polling());
    let error = exchange(session);
    assert!(error.data_range().is_none());
    assert!(error.result.unwrap_err().contains("exception 0x02"));
    let expected = [
        "230", "230", "230", "230", "ABCD", "50", "false", "false", "2002",
    ];
    for group in &groups {
        assert!(session.send(read()).is_err());
        let e = exchange(session);
        assert_eq!(e.indices, group.indices);
        assert_eq!(e.data_range().unwrap().start, payload_offset);
        for i in e.indices.iter().copied() {
            let point = &template.points[i];
            assert_eq!(point.decode(&e).unwrap().to_string(), expected[i]);
            if i == 3 {
                assert_eq!(point.wire(&e).unwrap(), [0, 0, 0x66, 0x43]);
                assert_eq!(
                    point.rx_range(&e).unwrap(),
                    payload_offset + 12..payload_offset + 16
                );
            }
        }
    }
    assert!(!session.probing());
    assert!(session.probe(groups.clone(), Some(99)).is_err());
    session.probe(groups.clone(), Some(100)).unwrap();
    for group in &groups {
        assert!(session.polling());
        assert_eq!(exchange(session).indices, group.indices);
    }
    assert_eq!(exchange(session).indices, groups[0].indices);
    session.stop_probe();
    assert!(!session.polling());
}

fn exercise_simulator(config: Config) {
    let mut session = connect(config.clone());
    exercise_template(
        &mut session,
        if matches!(config.transport, Transport::Tcp { .. }) {
            9
        } else {
            3
        },
    );
    let read_range = |fc, address, quantity| Request::Read {
        fc,
        address,
        quantity,
    };
    let write_range = |fc, address, values| Request::Write {
        fc,
        address,
        values,
    };

    assert_response(
        &mut session,
        read_range(1, 0, 3),
        Reply::Values(vec![0, 0, 0]),
    );
    assert_response(
        &mut session,
        read_range(2, 0, 4),
        Reply::Values(vec![1, 0, 1, 0]),
    );
    assert_response(&mut session, read(), Reply::Values(vec![1000, 1001]));
    assert_response(
        &mut session,
        read_range(4, 254, 2),
        Reply::Values(vec![2254, 2255]),
    );

    assert_response(&mut session, write_range(5, 0, vec![1]), Reply::Written);
    assert_response(&mut session, read_range(1, 0, 2), Reply::Values(vec![1, 0]));
    assert_response(&mut session, write_range(6, 0, vec![42]), Reply::Written);
    assert_response(&mut session, read(), Reply::Values(vec![42, 1001]));
    let bits = vec![1, 0, 0, 1, 0, 0, 0, 0, 1, 1];
    assert_response(
        &mut session,
        write_range(15, 3, bits.clone()),
        Reply::Written,
    );
    assert_response(&mut session, read_range(1, 3, 10), Reply::Values(bits));
    assert_response(
        &mut session,
        write_range(16, 1, vec![65535, 256]),
        Reply::Written,
    );
    assert_response(
        &mut session,
        read_range(3, 0, 3),
        Reply::Values(vec![42, 65535, 256]),
    );

    assert_response(
        &mut session,
        Request::Raw {
            fc: 0x41,
            data: vec![0xaa, 0xbb],
            expected_len: Some(6),
        },
        Reply::Raw(vec![0xaa, 0xbb]),
    );
    session.send(read_range(3, 256, 1)).unwrap();
    assert!(
        exchange(&mut session)
            .result
            .unwrap_err()
            .contains("exception 0x02")
    );
    assert!(session.connected());
    session.poll(read(), 100).unwrap();
    for _ in 0..3 {
        assert_eq!(
            exchange(&mut session).result,
            Ok(Reply::Values(vec![42, 65535]))
        );
    }
    session.stop_poll();
    session.disconnect();
    assert!(matches!(event(&mut session), Event::Disconnected(None)));

    // The fixture retains only its own writes across transport reconnects.
    let mut reopened = connect(config);
    assert_response(&mut reopened, read(), Reply::Values(vec![42, 65535]));
    reopened.disconnect();
    assert!(matches!(event(&mut reopened), Event::Disconnected(None)));
}

#[test]
fn tcp_simulator_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let mut device = simulator::Device::new();
        for _ in 0..2 {
            let (mut peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            device.tcp(&mut peer).unwrap();
        }
    });
    exercise_simulator(Config {
        transport: Transport::Tcp {
            host: "127.0.0.1".into(),
            port,
        },
        unit: 1,
        timeout_ms: 1500,
    });
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn rtu_simulator_round_trip() {
    let mut bus = simulator::rtu::Bus::new().unwrap();
    let path = bus.path();
    let (stop, control) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut device = simulator::Device::new();
        while matches!(
            control.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ) {
            bus.step(&mut device).unwrap();
        }
    });
    exercise_simulator(Config {
        transport: Transport::Rtu {
            path,
            baud: 9600,
            data_bits: 8,
            parity: engine::modbus::Parity::None,
            stop_bits: 1,
        },
        unit: 1,
        timeout_ms: 1500,
    });
    drop(stop);
    server.join().unwrap();
}
