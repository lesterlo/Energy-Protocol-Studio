//! Run only from scripts/test-goose-lab.sh inside the isolated namespace.
#![cfg(target_os = "linux")]
use engine::{Session, goose, scl::Catalog};
use std::{
    thread,
    time::{Duration, Instant},
};

const CID: &str = include_str!(
    "../../../third_party/libiec61850/examples/server_example_goose/simpleIO_direct_control_goose.cid"
);

#[test]
#[ignore = "requires private veth pair and separate upstream publisher"]
fn upstream_conflicts_remain_raw_during_reload() {
    assert_eq!(goose::interfaces().unwrap(), ["ept-rx", "ept-tx"]);
    let dir = tempfile::tempdir().unwrap();
    let session = Session::open(dir.path().into()).unwrap();
    let store = session.scl();
    let monitor = session.goose();
    monitor
        .submit(goose::Command::Start("ept-rx".into()))
        .recv()
        .unwrap()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut first = None;
    for sq in 0..4 {
        let stream = loop {
            let capture = monitor.snapshot();
            assert!(capture.running);
            if let Some(s) = capture.streams.first()
                && s.frame.sq_num == sq
            {
                break s.clone();
            }
            assert!(Instant::now() < deadline, "missing frame {sq}");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(*first.get_or_insert(stream.id), stream.id);
        store.replace(Catalog::parse(CID).unwrap());
        let state = store.snapshot();
        assert!(state.selected.is_none());
        store.select(state.generation, 0).unwrap();
        assert!(
            store
                .snapshot()
                .mapping(&stream.frame)
                .unwrap_err()
                .contains("confRev")
        );
        assert_eq!(stream.frame.values.len(), if sq == 3 { 4 } else { 3 });
        assert!(Catalog::parse("<SCL>").map(|c| store.replace(c)).is_err());
        assert_eq!(store.snapshot().selected, Some(0));
        store.unload();
        assert!(store.snapshot().mapping(&stream.frame).is_err());
    }
    monitor
        .submit(goose::Command::Stop)
        .recv()
        .unwrap()
        .unwrap();
}
