use super::*;
use ::bacnet::Link;
use std::thread;

#[path = "../../examples/bacnet_sim/device.rs"]
mod device;

fn point(address: Address, kind: u16) -> Point {
    Point {
        address,
        property: Property {
            object_type: kind,
            instance: 1,
            property_id: PRESENT_VALUE,
            array_index: None,
        },
    }
}

fn config() -> Config {
    Config {
        transport: Transport::Ip {
            bind: "127.0.0.1:0".parse().unwrap(),
            broadcast: "127.255.255.255:47808".parse().unwrap(),
        },
        timeout_ms: 100,
        retries: 0,
    }
}

fn wait(s: &mut Session) {
    let start = Instant::now();
    while s.busy() {
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "BACnet worker did not finish"
        );
        thread::sleep(Duration::from_millis(2));
        s.refresh();
    }
}

fn server() -> Link {
    Link::udp(
        "127.0.0.1:0".parse().unwrap(),
        "127.255.255.255:47808".parse().unwrap(),
    )
    .unwrap()
}

#[test]
fn reads_polling_errors_staleness_and_reconnect() {
    let mut s = Session::default();
    let link = server();
    let address = link.local_address().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let meter = thread::spawn(move || device::serve(link, "", &flag).unwrap());
    s.connect(config()).unwrap();
    wait(&mut s);
    s.discover(address, None, None).unwrap();
    assert!(s.discover(address, None, None).is_err());
    wait(&mut s);
    assert_eq!(s.devices.len(), 1);
    assert_eq!(s.device_name(&s.devices[0]), Some("Energy Meter Simulator"));
    s.browse(s.devices[0].clone(), 1).unwrap();
    wait(&mut s);
    let page = s.page.as_ref().unwrap();
    assert_eq!(page.count, 8);
    assert_eq!(page.objects[1].name, "Voltage");
    let voltage = point(address, 0);
    s.read(voltage, true).unwrap();
    wait(&mut s);
    let readings = &s.sample.as_ref().unwrap().readings;
    assert_eq!(quality(readings), "Good");
    assert!(display(&readings[0], readings).ends_with(" V"));
    let mut unknown = voltage;
    unknown.property.property_id = 999;
    s.read(unknown, false).unwrap();
    wait(&mut s);
    assert!(s.error.as_deref().unwrap().contains("Unknown property"));
    assert!(s.sample.is_none());
    for t in [0, 3, 13, 0] {
        s.add(point(address, t), object_label(t, 1)).unwrap();
    }
    assert_eq!(s.watch().len(), 3);
    assert!(s.poll(Some(99)).is_err());
    s.poll(Some(500)).unwrap();
    assert!(s.read(voltage, true).is_err());
    wait(&mut s);
    assert!(s.polling());
    for (w, expected) in s.watch()[1..]
        .iter()
        .zip([["Active", "Inactive"], ["Running", "Stopped"]])
    {
        let readings = &w.last.as_ref().unwrap().readings;
        assert!(expected.contains(&display(&readings[0], readings).as_str()));
    }
    assert!(s.remove(voltage).is_err());
    let t0 = s.watch()[0].last.as_ref().unwrap().time;
    let deadline = Instant::now() + Duration::from_secs(3);
    while s.watch()[0].last.as_ref().unwrap().time == t0 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
        s.refresh();
    }
    wait(&mut s);
    s.cancel();
    let frames = s.traffic.len();
    thread::sleep(Duration::from_millis(525));
    s.refresh();
    assert!(!s.polling() && !s.busy());
    assert_eq!(s.traffic.len(), frames);
    stop.store(true, Ordering::Release);
    meter.join().unwrap();
    s.poll(None).unwrap();
    wait(&mut s);
    assert!(
        s.watch()
            .iter()
            .all(|w| w.quality() == "Stale" && w.last.is_some())
    );
    assert!(s.traffic.iter().any(|f| f.tx));
    assert!(s.traffic.iter().any(|f| !f.tx));
    s.disconnect();
    wait(&mut s);
    assert!(!s.active());
    s.connect(config()).unwrap();
    wait(&mut s);
    assert!(s.local.is_some() && s.watch().is_empty() && s.devices.is_empty());
}

#[test]
fn cancel_during_and_after_requests_keeps_link_available() {
    let peer = server();
    let address = peer.local_address().unwrap();
    let mut s = Session::default();
    s.connect(config()).unwrap();
    wait(&mut s);
    let local = s.local.unwrap();
    for delay in [0, 10, 125] {
        s.discover(address, None, None).unwrap();
        thread::sleep(Duration::from_millis(delay));
        s.cancel();
        wait(&mut s);
        assert_eq!(s.local, Some(local));
    }
    s.discover(address, None, None).unwrap();
    wait(&mut s);
    assert!(s.error.as_deref().unwrap().contains("No I-Am"));
    s.read(point(address, 0), false).unwrap();
    s.disconnect();
    wait(&mut s);
    assert!(!s.active());
}

#[test]
fn validate_inputs_and_report_quality() {
    let mut c = config();
    c.transport = Transport::Mstp {
        path: "unused".into(),
        baud: 38400,
        mac: 0,
        max_master: 0,
        max_info_frames: 1,
    };
    assert!(c.validate().is_err());
    for invalid in [
        "0.0.0.0:47808",
        "127.0.0.1:0",
        "224.0.0.1:47808",
        "255.255.255.255:47808",
    ] {
        assert!(
            point(Address::Ip(invalid.parse().unwrap()), 0)
                .validate()
                .is_err()
        );
    }
    assert!(point(Address::Mstp(255), 0).validate().is_err());
    let property = point(Address::Mstp(1), 0).property;
    let status = Reading {
        property: Property {
            property_id: 111,
            ..property
        },
        result: Ok(vec![Value::Bits(vec![false, true, false, false])]),
    };
    let reliability = Reading {
        property: Property {
            property_id: 103,
            ..property
        },
        result: Ok(vec![Value::Enumerated(2)]),
    };
    assert_eq!(quality(&[]), "Unknown");
    assert_eq!(quality(&[status, reliability]), "Fault, Reliability 2");
}
