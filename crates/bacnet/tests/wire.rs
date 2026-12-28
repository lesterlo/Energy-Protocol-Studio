use bacnet::{Address, Client, Link, Message, Property, Value};
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    thread,
    time::Duration,
};

const PRESENT: Property = Property {
    object_type: 0,
    instance: 1,
    property_id: 85,
    array_index: None,
};

#[test]
fn service_vectors() {
    for bytes in [
        &[0x10, 8][..],
        &[0x10, 8, 9, 0, 0x1a, 3, 0xe9],
        &[
            0x10, 0, 0xc4, 2, 0, 3, 0xe9, 0x22, 5, 0xc4, 0x91, 3, 0x21, 42,
        ],
        &[0, 5, 9, 12, 12, 2, 0, 3, 0xe9, 0x19, 76, 0x29, 0],
        &[
            0x30, 9, 12, 12, 2, 0, 3, 0xe9, 0x19, 76, 0x29, 0, 0x3e, 0x21, 8, 0x3f,
        ],
        &[0, 3, 0x2a, 14, 12, 0, 0, 0, 1, 0x1e, 9, 85, 9, 111, 0x1f],
        &[
            0x30, 0x2a, 14, 12, 0, 0, 0, 1, 0x1e, 0x29, 85, 0x4e, 0x44, 0x43, 0x66, 0x80, 0, 0x4f,
            0x29, 111, 0x5e, 0x91, 2, 0x91, 32, 0x5f, 0x1f,
        ],
        &[0x50, 1, 12, 0x91, 2, 0x91, 32],
    ] {
        let decoded = Message::decode(bytes).unwrap_or_else(|e| panic!("{bytes:?} {e}"));
        assert_eq!(decoded.encode().unwrap(), bytes);
        assert!(Message::decode(&bytes[..bytes.len() - 1]).is_err());
    }
    for bad in [
        &[0x10, 8, 9, 2, 0x19, 1][..],
        &[0x10, 8, 9, 0],
        &[
            0x30, 1, 12, 12, 0, 0, 0, 1, 0x19, 85, 0x3e, 0x75, 255, 255, 255, 255, 255, 0x3f,
        ],
        &[0x30, 1, 12, 12, 0, 0, 0, 1, 0x19, 85, 0x3e, 0x81, 7, 0x3f],
        &[0, 5, 1, 14, 12, 0, 0, 0, 1, 0x1e, 0x1f],
    ] {
        assert!(Message::decode(bad).is_err())
    }
}

#[test]
fn proprietary_values() {
    use Value::*;
    let message = Message::Ack {
        invoke: 37,
        property: Property {
            object_type: 900,
            instance: 3100000,
            property_id: 99999,
            array_index: Some(80000),
        },
        values: vec![
            Null,
            Boolean(true),
            Unsigned(u32::MAX),
            Signed(-129),
            Signed(128),
            Real(230.5),
            Double(3.25),
            Enumerated(99),
            ObjectId(12, 1001),
            Date([125, 10, 31, 5]),
            Time([8, 45, 0, 0]),
            String("test μ".into()),
            Octets(vec![1; 256]),
            Bits(vec![true, false, false, true]),
        ],
    };
    assert_eq!(
        Message::decode(&message.encode().unwrap()).unwrap(),
        message
    );
}

fn endpoint() -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)
}

#[test]
fn ignore_unrelated_replies_and_surface_segmentation() {
    let peer = UdpSocket::bind(endpoint()).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let target = Address::Ip(peer.local_addr().unwrap().to_string().parse().unwrap());
    let worker = thread::spawn(move || {
        let mut buf = [0; 100];
        let (n, src) = peer.recv_from(&mut buf).unwrap();
        assert_eq!(
            &buf[..n],
            [0x81, 10, 0, 17, 1, 4, 0, 5, 1, 12, 12, 0, 0, 0, 1, 0x19, 85]
        );
        let good = [
            0x81, 10, 0, 20, 1, 0, 0x30, 1, 12, 12, 0, 0, 0, 1, 0x19, 85, 0x3e, 0x21, 33, 0x3f,
        ];
        let mut wrong_peer = good;
        wrong_peer[18] = 99;
        UdpSocket::bind(endpoint())
            .unwrap()
            .send_to(&wrong_peer, src)
            .unwrap();
        for idx in [0, 3, 4, 5, 7, 8, 13, 15, 19] {
            let mut bad = good;
            bad[idx] += if idx == 5 { 8 } else { 1 };
            bad[18] = 42;
            peer.send_to(&bad, src).unwrap();
        }
        peer.send_to(&good, src).unwrap();
        let (_, src) = peer.recv_from(&mut buf).unwrap();
        peer.send_to(&[0x81, 10, 0, 11, 1, 0, 0x3c, 2, 0, 1, 12], src)
            .unwrap();
    });
    let mut client = Client::new(
        Link::udp(endpoint(), endpoint()).unwrap(),
        Duration::from_secs(1),
        0,
    );
    assert_eq!(client.read(target, PRESENT).unwrap(), [Value::Unsigned(33)]);
    let e = client.read(target, PRESENT).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    assert!(e.to_string().contains("Segmented"));
    worker.join().unwrap();
}

#[test]
fn broadcast_discovery_preserves_duplicate_ids_and_limits_outbound_apdu() {
    let peer = UdpSocket::bind(endpoint()).unwrap();
    let other = UdpSocket::bind(endpoint()).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let addr = peer.local_addr().unwrap().to_string().parse().unwrap();
    let worker = thread::spawn(move || {
        let mut buf = [0; 100];
        let (n, src) = peer.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], [0x81, 11, 0, 8, 1, 0, 0x10, 8]);
        let mut iam = [
            0x81, 11, 0, 19, 1, 0, 0x10, 0, 0xc4, 2, 0, 3, 0xe9, 0x21, 50, 0x91, 3, 0x21, 42,
        ];
        peer.send_to(&iam, src).unwrap();
        iam[1] = 10;
        peer.send_to(&iam, src).unwrap();
        other.send_to(&iam, src).unwrap();
        for _ in 0..21 {
            let (_, src) = peer.recv_from(&mut buf).unwrap();
            assert_eq!(buf[9], 12);
            peer.send_to(
                &[
                    0x81, 10, 0, 20, 1, 0, 0x30, buf[8], 12, 12, 0, 0, 0, 1, 0x19, 85, 0x3e, 0x21,
                    33, 0x3f,
                ],
                src,
            )
            .unwrap();
        }
    });
    let mut client = Client::new(
        Link::udp(endpoint(), addr).unwrap(),
        Duration::from_millis(250),
        0,
    );
    let devices = client.discover(Address::Broadcast, None, None).unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].instance, devices[1].instance);
    assert_ne!(devices[0].address, devices[1].address);
    assert_eq!(
        client
            .read_multiple(Address::Ip(addr), &[PRESENT; 21])
            .unwrap()
            .len(),
        21
    );
    worker.join().unwrap();
}

#[cfg(unix)]
#[test]
fn serial_crc_token_and_frame_vectors() {
    use serialport::{SerialPort, TTYPort};
    use std::io::{Read, Write};
    let (mut raw, slave) = TTYPort::pair().unwrap();
    raw.set_timeout(Duration::from_millis(100)).unwrap();
    let mut link = Link::serial(Box::new(slave), 38400, 0, 1, 1).unwrap();
    let who = Message::WhoIs {
        low: None,
        high: None,
    };
    // Independent CRC-8 (reflected poly 0x81) and CRC-16/X-25 vectors.
    let frame = [0x55, 0xff, 6, 0, 1, 0, 4, 142, 1, 0, 0x10, 8, 188, 249];
    for index in [7, 12] {
        let mut damaged = frame;
        damaged[index] ^= 1;
        raw.write_all(&damaged).unwrap();
        assert_eq!(link.recv(Duration::from_millis(15)).unwrap(), None);
    }
    raw.write_all(&frame).unwrap();
    assert_eq!(
        link.recv(Duration::from_millis(100)).unwrap(),
        Some((Address::Mstp(1), who.clone()))
    );
    link.send(Address::Mstp(1), &who).unwrap();
    link.recv(Duration::from_millis(10)).unwrap();
    assert_eq!(raw.bytes_to_read().unwrap(), 0);
    raw.write_all(&[0x55, 0xff, 0, 0, 1, 0, 0, 98]).unwrap();
    link.recv(Duration::from_millis(30)).unwrap();
    let mut sent = [0; 14];
    raw.read_exact(&mut sent).unwrap();
    assert_eq!(
        sent,
        [0x55, 0xff, 6, 1, 0, 0, 4, 159, 1, 0, 0x10, 8, 188, 249]
    );
}
