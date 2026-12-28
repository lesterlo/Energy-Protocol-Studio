//! Protocol proof on a loopback association. Exercise the private adapter
//! directly so a competing client can race a stale availability check.
use super::*;
use ffi::RcbWrite;
use std::{net::TcpListener, thread::sleep};

const TIMEOUT: Duration = Duration::from_secs(2);
const URCB: &str = "SyntheticLD0/GGIO1.RP.Events01";
const BRCB: &str = "SyntheticLD0/GGIO1.BR.Buffered01";

#[test]
fn loopback_report_contract() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut fixture = Fixture::start(port).unwrap();
    let connect = || Client::connect("127.0.0.1", port, TIMEOUT, TIMEOUT).unwrap();
    let mut client = connect();
    let mut other = connect();
    let mut mag = 99.0;
    for reference in [URCB, BRCB] {
        let buffered = reference == BRCB;
        let first = client.native.pin_mut().rcb(reference, false).unwrap();
        assert!(!first.enabled && !first.reserved && first.has_owner && first.owner.is_empty());
        assert_eq!(first.has_resv_tms, buffered);
        assert_eq!(first.dataset, "SyntheticLD0/GGIO1$Events");
        assert_eq!(
            client.native.pin_mut().directory(&first.dataset).unwrap(),
            [
                "SyntheticLD0/GGIO1.Values.mag[MX]",
                "SyntheticLD0/GGIO1.Values.flag[MX]"
            ]
        );
        assert!(
            !other
                .native
                .pin_mut()
                .rcb(reference, false)
                .unwrap()
                .enabled
        );
        assert!(
            client
                .native
                .pin_mut()
                .set_rcb(reference, RcbWrite::Reserve)
                .unwrap()
        );
        assert!(
            !other
                .native
                .pin_mut()
                .set_rcb(reference, RcbWrite::Reserve)
                .unwrap()
        );
        let reserved = client.native.pin_mut().rcb(reference, false).unwrap();
        assert!(reserved.local_owner && !reserved.enabled);
        assert_eq!(reserved.reserved, !buffered);
        assert_eq!(reserved.resv_tms, if buffered { 30 } else { 0 });
        client.native.pin_mut().listen(&first.rpt_id).unwrap();
        if buffered {
            fixture.update(mag);
            sleep(Duration::from_millis(100));
        }
        assert!(
            client
                .native
                .pin_mut()
                .set_rcb(reference, RcbWrite::Enable)
                .unwrap()
        );
        if !buffered {
            fixture.update(mag);
        }
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < TIMEOUT);
            assert!(client.is_connected());
            let batch = client.native.pin_mut().deliveries();
            assert_eq!(batch.dropped, 0);
            if let Some(event) = batch
                .reports
                .iter()
                .find(|e| e.members[0].value == mag.to_string())
            {
                assert_eq!(event.members.len(), 1);
                assert_eq!(event.members[0].index, 0);
                assert_eq!(event.members[0].reason, 1);
                assert_eq!(event.dataset, first.dataset);
                assert_eq!(event.conf_rev, 1);
                assert_eq!(event.entry_id.is_empty(), !buffered);
                break;
            }
            sleep(Duration::from_millis(5));
        }
        assert!(client.variables("SyntheticLarge", None).unwrap().more);
        assert_eq!(
            client.read("SyntheticLD0", "GGIO1$MX$Values$mag").unwrap(),
            Value::Float32(mag)
        );
        for action in [RcbWrite::Disable, RcbWrite::Release] {
            let block = client.native.pin_mut().rcb(reference, true).unwrap();
            assert!(block.local_owner);
            assert!(client.native.pin_mut().set_rcb(reference, action).unwrap());
        }
        let free = other.native.pin_mut().rcb(reference, false).unwrap();
        assert!(!free.enabled && !free.reserved && free.owner.is_empty() && free.resv_tms == 0);
        mag += 1.0;
    }
    let writes = fixture
        .access()
        .into_iter()
        .filter(|s| s.starts_with("write"))
        .collect::<Vec<_>>();
    assert_eq!(
        writes,
        [
            "write Events01.Resv",
            "write Events01.Resv",
            "write Events01.RptEna",
            "write Events01.RptEna",
            "write Events01.Resv",
            "write Buffered01.ResvTms",
            "write Buffered01.ResvTms",
            "write Buffered01.RptEna",
            "write Buffered01.RptEna",
            "write Buffered01.ResvTms"
        ]
    );
    drop(client);
    assert!(connect().is_connected());
}

#[test]
fn bounded_callback_drops_and_retired_ids() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let _fixture = Fixture::start(port).unwrap();
    let mut client = Client::connect("127.0.0.1", port, TIMEOUT, TIMEOUT).unwrap();
    client.native.pin_mut().listen("Live").unwrap();
    client.native.pin_mut().inject_segment("Live", 0);
    for _ in 0..515 {
        client.native.pin_mut().inject_segment("Live", 1);
    }
    let batch = client.take_reports();
    assert_eq!(batch.dropped, 4);
    assert_eq!(batch.reports.len(), 512);
    let r = &batch.reports[0];
    assert_eq!(r.fields, 260);
    assert!(r.more_segments);
    assert_eq!(r.members.len(), 1);
    assert_eq!(r.members[0].index, 1);
    assert_eq!(r.members[0].reason, 0);
    assert_eq!(r.members[0].value, "false");
    // With 4095 included members, reject an entire two-member report
    // without consuming the last free slot. Draining resets both budgets.
    for _ in 0..273 {
        client.native.pin_mut().inject_segment("Live", 15);
    }
    for size in [2, 1, 1] {
        client.native.pin_mut().inject_segment("Live", size);
    }
    let full = client.take_reports();
    assert_eq!(full.dropped, 2);
    assert_eq!(full.reports.len(), 274);
    assert_eq!(full.reports.last().unwrap().members.len(), 1);
    client.native.pin_mut().inject_segment("Live", 1);
    assert_eq!(client.take_reports().reports.len(), 1);
    client.native.pin_mut().listen("").unwrap();
    client.native.pin_mut().inject_segment("Live", 1);
    client.native.pin_mut().listen("Buffered").unwrap();
    client.native.pin_mut().inject_segment("Live", 1);
    let retired = client.take_reports();
    assert_eq!(retired.dropped, 0);
    assert!(retired.reports.is_empty());
}
