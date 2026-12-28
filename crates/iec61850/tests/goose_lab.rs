//! Run via scripts/test-goose-lab.sh. The test only listens.
#![cfg(target_os = "linux")]
use iec61850::{
    Value,
    goose::{
        Data, Vlan,
        capture::{Capture, interfaces},
        decode,
    },
};
use std::{
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires private veth pair and separate upstream publisher"]
fn receives_upstream_goose() {
    assert_eq!(interfaces().unwrap(), ["ept-rx", "ept-tx"]);
    let mut capture = Capture::start("ept-rx").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    for sq in 0..4 {
        let (received, bytes) = loop {
            if let Some(packet) = capture.try_frame().unwrap() {
                break packet;
            }
            assert!(Instant::now() < deadline, "missing upstream frame {sq}");
            thread::sleep(Duration::from_millis(5));
        };
        assert!(received <= Instant::now());
        let frame = decode(&bytes).unwrap();
        assert_eq!(frame.vlan, Some(Vlan { id: 0, priority: 4 }));
        assert_eq!(frame.app_id, 1000);
        assert_eq!(frame.go_cb_ref, "simpleIOGenericIO/LLN0$GO$gcbAnalogValues");
        assert_eq!(frame.data_set, "simpleIOGenericIO/LLN0$AnalogValues");
        assert_eq!((frame.st_num, frame.sq_num, frame.ttl_ms), (1, sq, 500));
        let mut values = vec![
            Data::Scalar(Value::Integer(1234)),
            Data::BinaryTime(vec![0; 6]),
            Data::Scalar(Value::Integer(5678)),
        ];
        if sq == 3 {
            values.push(Data::Scalar(Value::Boolean(true)));
        }
        assert_eq!(frame.values, values);
    }
    assert_eq!(capture.dropped(), 0);
    capture.stop();
    assert!(capture.try_frame().is_err());
}
