#[path = "../examples/bacnet_sim/device.rs"]
mod device;
use bacnet::{Address, Client, Error, Link, Property, Value};
use engine::bacnet::open_mstp;
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

fn property(
    object_type: u16,
    instance: u32,
    property_id: u32,
    array_index: Option<u32>,
) -> Property {
    Property {
        object_type,
        instance,
        property_id,
        array_index,
    }
}

fn exercise(link: Link, server: Link, fault: &str, timeout: Duration) {
    let address = server.local_address().unwrap();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let worker = scope.spawn(|| device::serve(server, fault, &stop));
        let mut client = Client::new(link, timeout, 0);
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let devices = client
                .discover(Address::Broadcast, Some(1000), Some(1001))
                .unwrap();
            assert_eq!(devices.len(), 1);
            assert_eq!(devices[0].address, address);
            assert_eq!(devices[0].instance, 1001);
            let count = property(8, 1001, 76, Some(0));
            if fault == "timeout" {
                assert_eq!(
                    client.read(address, count).unwrap_err().kind(),
                    io::ErrorKind::TimedOut
                );
                return;
            }
            assert_eq!(client.read(address, count).unwrap(), [Value::Unsigned(8)]);
            let props = [
                property(8, 1001, 76, Some(1)),
                property(0, 1, 85, None),
                property(0, 1, 117, None),
                property(0, 1, 111, None),
                property(0, 1, 9999, None),
                property(3, 1, 85, None),
                property(13, 1, 85, None),
                property(13, 1, 110, Some(2)),
                property(2, 1, 117, None),
            ];
            let result = client.read_multiple(address, &props).unwrap();
            assert_eq!(result[0].result, Ok(vec![Value::ObjectId(8, 1001)]));
            assert!(matches!(result[1].result.as_deref(),Ok([Value::Real(v)]) if *v >=230.5));
            assert_eq!(result[2].result, Ok(vec![Value::Enumerated(5)]));
            assert_eq!(result[3].result, Ok(vec![Value::Bits(vec![false; 4])]));
            assert_eq!(result[4].result, Err(Error { class: 2, code: 32 }));
            assert!(matches!(
                result[5].result.as_deref(),
                Ok([Value::Enumerated(0 | 1)])
            ));
            assert!(matches!(
                result[6].result.as_deref(),
                Ok([Value::Unsigned(1 | 2)])
            ));
            assert_eq!(result[7].result, Ok(vec![Value::String("Running".into())]));
            assert_eq!(result[8].result, Ok(vec![Value::Enumerated(19)]));
            let traffic = client.take_traffic();
            assert!(
                traffic
                    .iter()
                    .any(|t| t.summary().contains("property 76[0] = 8"))
            );
            assert!(
                traffic
                    .iter()
                    .any(|t| t.summary().contains("ReadPropertyMultiple"))
            );
            if matches!(address, Address::Mstp(_)) {
                assert!(traffic.iter().any(|t| t.summary() == "MS/TP Token"));
                assert!(
                    traffic
                        .iter()
                        .any(|t| t.tx && t.bytes.starts_with(&[0x55, 0xff, 0, 1, 0]))
                );
                assert!(
                    traffic
                        .iter()
                        .any(|t| !t.tx && t.bytes.starts_with(&[0x55, 0xff, 6, 0, 1]))
                );
            }
            assert!(traffic.iter().any(|t| t.tx));
            assert!(traffic.iter().any(|t| !t.tx));
            if fault == "no-rpm" {
                let requests = traffic
                    .iter()
                    .filter(|t| {
                        t.tx && match address {
                            Address::Mstp(_) => t.bytes[2] == 5,
                            _ => t.bytes[5] == 4,
                        }
                    })
                    .count();
                assert_eq!(requests, 2 + props.len());
            }
            client.set_cancel_flag(Arc::new(AtomicBool::new(true)));
            assert_eq!(
                client.read(address, count).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
        }));
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap().unwrap();
        if let Err(e) = run {
            std::panic::resume_unwind(e)
        }
    })
}

#[test]
fn loopback_reads_errors_fallback_timeout_and_reconnect() {
    let any = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let mut bind = any;
    for fault in ["", "no-rpm", "timeout"] {
        let server = Link::udp(bind, any).unwrap();
        let Address::Ip(addr) = server.local_address().unwrap() else {
            unreachable!()
        };
        bind = addr;
        exercise(
            Link::udp(any, addr).unwrap(),
            server,
            fault,
            Duration::from_millis(100),
        );
    }
}

#[test]
fn mstp_validates_the_bus_before_opening_the_port() {
    for (baud, mac, max_master, max_info) in [(0, 0, 1, 1), (38400, 2, 1, 1), (9600, 1, 1, 0)] {
        let link = open_mstp("", baud, mac, max_master, max_info);
        assert!(matches!(link, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
    }
}

#[cfg(unix)]
#[test]
fn mstp_token_and_reads_on_pty() {
    exercise_pty("")
}
#[cfg(unix)]
#[test]
fn mstp_timeout() {
    exercise_pty("timeout")
}
#[cfg(unix)]
#[test]
fn mstp_rpm_fallback() {
    exercise_pty("no-rpm")
}

#[cfg(unix)]
fn exercise_pty(fault: &str) {
    use serialport::{SerialPort, TTYPort};
    let (master, slave) = TTYPort::pair().unwrap();
    let server = Link::serial(Box::new(master), 38400, 1, 1, 1).unwrap();
    let link = open_mstp(&slave.name().unwrap(), 38400, 0, 1, 1).unwrap();
    exercise(link, server, fault, Duration::from_millis(1500));
}

#[cfg(unix)]
#[test]
fn mstp_join_running_simulator() {
    use serialport::{SerialPort, TTYPort};
    let (master, slave) = TTYPort::pair().unwrap();
    let server = Link::serial(Box::new(master), 38400, 1, 1, 1).unwrap();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let worker = scope.spawn(|| device::serve_meter(server, "", &stop, Some(&slave)));
        thread::sleep(Duration::from_secs(4));
        let connect = || -> io::Result<_> {
            let queued = slave.bytes_to_read()?;
            let link = open_mstp(&slave.name().unwrap(), 38400, 0, 1, 1)?;
            let mut client = Client::new(link, Duration::from_millis(1500), 0);
            let devices = client.discover(Address::Mstp(1), None, None)?;
            let count = client.read(Address::Mstp(1), property(8, 1001, 76, Some(0)))?;
            Ok((queued, devices, count))
        };
        let first = connect();
        thread::sleep(Duration::from_secs(2));
        let second = connect();
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap().unwrap();
        for result in [first, second] {
            let (queued, devices, count) = result.unwrap();
            assert!((32..=64).contains(&queued), "{queued} unread bytes");
            assert_eq!(devices.len(), 1);
            assert_eq!(count, [Value::Unsigned(8)]);
        }
    });
}
