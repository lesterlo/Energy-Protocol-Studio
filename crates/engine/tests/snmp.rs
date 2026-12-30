#[path = "../examples/snmp_sim/agent.rs"]
mod agent;

use async_snmp::RunningAgent;
use engine::snmp::*;
use std::time::Duration;
use tokio::{
    net::UdpSocket,
    time::{sleep, timeout},
};

fn config(agent: &RunningAgent) -> Config {
    Config {
        port: agent.bound_addresses()[0].local_addr.port(),
        timeout_ms: 1000,
        retries: 0,
        ..Config::default()
    }
}

fn meter() -> Oid {
    parse_oid("1.3.6.1.4.1.32473.1.1").unwrap()
}
fn point(index: u32) -> Oid {
    meter().child(index).child(0)
}
fn diagnostic(index: u32) -> Oid {
    meter().parent().unwrap().child(2).child(index).child(0)
}

async fn drain(session: &mut Session) {
    timeout(Duration::from_secs(6), async {
        while session.busy {
            session.update();
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("worker should finish");
}

async fn prepare(session: &mut Session, config: Config) {
    session.connect(config).unwrap();
    drain(session).await;
    assert!(session.ready, "{:?}", session.error);
    assert!(!session.responded);
    assert!(session.traffic.is_empty());
}

async fn request(session: &mut Session, op: Operation, oids: Vec<Oid>) {
    session.request(op, oids, 0, 3, 100).unwrap();
    drain(session).await;
    assert_eq!(session.error, None);
    assert!(session.responded);
    assert!(session.elapsed.is_some());
}

#[test]
fn snmp_validation_limits_and_credentials() {
    for invalid in [
        "",
        ".",
        "1",
        "1..3",
        "3.1",
        "1.40",
        "1.+2",
        "1.4294967296",
        "x.0",
        &"1.".repeat(130),
    ] {
        assert!(parse_oid(invalid).is_err());
    }
    assert_eq!(parse_oid(".1.3.6").unwrap(), parse_oid("1.3.6").unwrap());
    let mut cfg = Config {
        version: Version::V3,
        ..Config::default()
    };
    assert!(cfg.validate().is_err());
    cfg.username = "reader".into();
    assert!(cfg.validate().is_err());
    cfg.auth_password = "example-auth".into();
    assert!(cfg.validate().is_err());
    cfg.level = SecurityLevel::AuthNoPriv;
    cfg.validate().unwrap();
    let mut session = Session::default();
    for i in 0..256 {
        session.watch_add(point(i)).unwrap();
    }
    assert!(session.watch_add(point(256)).is_err());
    session.watch_remove(&point(1));
    assert!(session.watch_add(point(2)).is_err());
    assert!(session.poll(true, 99).is_err());
}

#[tokio::test]
async fn snmp_v2c_values_bulk_and_walk_boundaries() {
    let agent = agent::spawn(0).await.unwrap();
    let mut session = Session::default();
    prepare(&mut session, config(&agent)).await;
    request(
        &mut session,
        Operation::Get,
        vec![point(1), point(6), diagnostic(2), point(30)],
    )
    .await;
    assert_eq!(session.results[0].value, Value::Gauge32(2305));
    assert_eq!(session.results[1].value, Value::Counter64(u64::MAX - 1));
    assert_eq!(
        session.results[2].value,
        Value::OctetString(vec![0, 255, 128, 0].into())
    );
    assert_eq!(session.results[3].value, Value::NoSuchObject);
    assert_eq!(session.traffic.len(), 2);
    assert!(session.traffic[0].tx);
    assert!(session.traffic[1].received);
    assert!(
        session
            .traffic
            .iter()
            .all(|f| f.bytes > 0 && f.time.ends_with('Z'))
    );
    assert_eq!(session.traffic[0].id, session.traffic[1].id);
    request(
        &mut session,
        Operation::Get,
        vec![parse_oid("1.3.6.1.2.1.1.3.0").unwrap()],
    )
    .await;
    assert!(matches!(session.results[0].value, Value::TimeTicks(_)));
    request(&mut session, Operation::GetNext, vec![point(1)]).await;
    assert_eq!(session.results[0].oid, point(2));
    session
        .request(Operation::GetBulk, vec![meter(), point(2)], 1, 3, 100)
        .unwrap();
    drain(&mut session).await;
    assert_eq!(
        session
            .results
            .iter()
            .map(|v| v.oid.clone())
            .collect::<Vec<_>>(),
        [point(1), point(3), point(4), point(5)]
    );
    for op in [Operation::Walk, Operation::BulkWalk] {
        request(&mut session, op, vec![meter()]).await;
        assert_eq!(session.results.len(), 6);
        assert_eq!(session.results.last().unwrap().oid, point(6));
        session.request(op, vec![meter()], 0, 3, 2).unwrap();
        drain(&mut session).await;
        assert_eq!(session.results.len(), 2);
        assert!(session.status.contains("limit"));
    }
    assert!(
        session
            .request(Operation::Walk, vec![point(1), point(2)], 0, 1, 100)
            .is_err()
    );
    assert!(
        session
            .request(Operation::GetBulk, vec![meter()], 0, 101, 100)
            .is_err()
    );
}

#[tokio::test]
async fn snmp_v3_all_levels_context_and_wrong_password() {
    let agent = agent::spawn(0).await.unwrap();
    let mut session = Session::default();
    let mut cfg = Config {
        version: Version::V3,
        username: "reader".into(),
        auth_password: "example-auth".into(),
        priv_password: "example-priv".into(),
        context: "lab".into(),
        ..config(&agent)
    };
    for level in [
        SecurityLevel::NoAuthNoPriv,
        SecurityLevel::AuthNoPriv,
        SecurityLevel::AuthPriv,
    ] {
        cfg.level = level;
        prepare(&mut session, cfg.clone()).await;
        request(
            &mut session,
            Operation::Get,
            vec![diagnostic(1), diagnostic(3), point(1)],
        )
        .await;
        assert_eq!(
            session.results[0].value,
            Value::Integer(level.to_flags().into())
        );
        assert_eq!(session.results[1].value, Value::OctetString("lab".into()));
        assert_eq!(session.results[2].value, Value::Gauge32(2305));
    }
    cfg.auth_password = "wrong-example".into();
    prepare(&mut session, cfg).await;
    session
        .request(Operation::Get, vec![point(1)], 0, 1, 100)
        .unwrap();
    drain(&mut session).await;
    assert!(session.error.is_some());
    assert!(session.results.is_empty());
    for text in session
        .traffic
        .iter()
        .map(|f| &f.status)
        .chain(session.error.iter())
    {
        assert!(
            !text.contains("wrong-example")
                && !text.contains("example-priv")
                && !text.contains("reader")
        );
    }
}

async fn receive(socket: &UdpSocket) -> (Vec<u8>, std::net::SocketAddr) {
    let mut data = vec![0; 2048];
    let (len, peer) = timeout(Duration::from_secs(2), socket.recv_from(&mut data))
        .await
        .unwrap()
        .unwrap();
    data.truncate(len);
    (data, peer)
}

async fn reply(socket: &UdpSocket, request_oid: &Oid, response: VarBind) {
    use async_snmp::{
        DecodeConfig, ResponsePdu,
        message::{CommunityMessage, Message},
    };
    let (data, sender) = receive(socket).await;
    let request = Message::decode(data.into(), DecodeConfig::default())
        .unwrap()
        .value
        .into_pdu()
        .unwrap();
    assert_eq!(request.varbinds(), &[VarBind::null(request_oid.clone())]);
    let response = ResponsePdu::success(
        async_snmp::Version::V2c,
        request.request_id(),
        vec![response],
    )
    .unwrap();
    let bytes = CommunityMessage::v2c("public", response)
        .unwrap()
        .encode()
        .unwrap();
    socket.send_to(&bytes, sender).await.unwrap();
}

#[tokio::test]
async fn snmp_test_agent_checks_uptime_then_one_readable_object_only_if_missing() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config {
        port: socket.local_addr().unwrap().port(),
        timeout_ms: 500,
        retries: 0,
        ..Config::default()
    };
    let mut session = Session::default();
    prepare(&mut session, cfg).await;
    let uptime = parse_oid("1.3.6.1.2.1.1.3.0").unwrap();
    let root = parse_oid("1.3.6.1.4.1").unwrap();
    let scalar = |value| VarBind::new(uptime.clone(), value);
    session.test_agent().unwrap();
    reply(&socket, &uptime, scalar(Value::TimeTicks(10))).await;
    drain(&mut session).await;
    assert_eq!(session.results, [scalar(Value::TimeTicks(10))]);
    assert!(session.status.contains("sysUpTime.0"));
    assert_eq!(session.traffic.len(), 2);

    for missing in [Value::NoSuchObject, Value::NoSuchInstance] {
        session.traffic.clear();
        session.test_agent().unwrap();
        let sequence = session.sequence;
        reply(&socket, &uptime, scalar(missing.clone())).await;
        let sample = VarBind::new(point(1), Value::Gauge32(2305));
        reply(&socket, &root, sample.clone()).await;
        drain(&mut session).await;
        assert_eq!(session.error, None);
        assert_eq!(session.sequence, sequence);
        assert_eq!(session.results, [sample]);
        assert!(session.status.contains("GETNEXT"));
        assert!(session.status.contains(&point(1).to_string()));
        assert_eq!(session.traffic.len(), 4);
        assert_eq!(session.traffic[0].operation, Operation::Get);
        assert_eq!(session.traffic[1].bindings, [scalar(missing)]);
        assert_eq!(session.traffic[2].operation, Operation::GetNext);
        assert_ne!(session.traffic[0].id, session.traffic[2].id);
    }

    session.traffic.clear();
    session.test_agent().unwrap();
    reply(&socket, &uptime, scalar(Value::NoSuchObject)).await;
    reply(
        &socket,
        &root,
        VarBind::new(root.clone(), Value::EndOfMibView),
    )
    .await;
    drain(&mut session).await;
    assert!(
        session
            .error
            .as_ref()
            .unwrap()
            .contains("no readable object")
    );
    assert!(session.results.is_empty());
    assert_eq!(session.traffic.len(), 4);

    session.traffic.clear();
    session
        .request(Operation::Get, vec![uptime.clone()], 0, 1, 1)
        .unwrap();
    reply(&socket, &uptime, scalar(Value::NoSuchObject)).await;
    drain(&mut session).await;
    assert_eq!(session.error, None);
    assert_eq!(session.results, [scalar(Value::NoSuchObject)]);
    assert_eq!(session.traffic.len(), 2);

    session.traffic.clear();
    session.test_agent().unwrap();
    drain(&mut session).await;
    assert!(session.error.as_ref().unwrap().contains("Timeout"));
    assert_eq!(session.traffic.len(), 2);
    assert!(session.results.is_empty());
}

#[tokio::test]
async fn snmp_watch_preserves_last_good_on_timeout_and_clears_on_reconnect() {
    let agent = agent::spawn(0).await.unwrap();
    let relay = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config {
        port: relay.local_addr().unwrap().port(),
        timeout_ms: 300,
        ..config(&agent)
    };
    let mut session = Session::default();
    session.watch_add(point(1)).unwrap();
    session.watch_add(point(7)).unwrap();
    prepare(&mut session, cfg.clone()).await;
    session.read_watches().unwrap();
    let (bytes, manager) = receive(&relay).await;
    session.update();
    assert_eq!(session.traffic.len(), 1);
    session.traffic.clear();
    relay
        .send_to(&bytes, agent.bound_addresses()[0].local_addr)
        .await
        .unwrap();
    let (response, _) = receive(&relay).await;
    // The same response arriving on another source port must be ignored.
    let different_port = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    different_port.send_to(&response, manager).await.unwrap();
    sleep(Duration::from_millis(20)).await;
    session.update();
    assert!(session.busy && !session.responded);
    relay.send_to(&response, manager).await.unwrap();
    drain(&mut session).await;
    let watch = &session.watches[0];
    assert_eq!(watch.latest, Some(Value::Gauge32(2305)));
    assert!(watch.latency.is_some());
    let observed = watch.observed.clone().unwrap();
    assert!(observed.ends_with('Z'));
    assert!(session.watches[1].error.is_some());
    session.poll(true, 100).unwrap();
    drain(&mut session).await;
    assert!(session.error.as_ref().unwrap().contains("Timeout"));
    assert!(session.watches[0].error.is_some());
    assert_eq!(session.watches[0].latest, Some(Value::Gauge32(2305)));
    assert_eq!(session.watches[0].observed.as_ref(), Some(&observed));
    assert!(!session.traffic.back().unwrap().received);
    sleep(Duration::from_millis(110)).await;
    session.update();
    assert!(session.polling && session.busy);
    session.disconnect();
    assert!(!session.busy && !session.polling);
    prepare(&mut session, cfg).await;
    assert_eq!(session.watches.len(), 2);
    assert!(session.watches[0].latest.is_none());
    prepare(&mut session, config(&agent)).await;
    assert!(session.watches.is_empty());
}

#[tokio::test]
async fn snmp_cancellation_discards_previous_generation_and_retries_are_bounded() {
    let sink = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config {
        port: sink.local_addr().unwrap().port(),
        retries: 1,
        timeout_ms: 100,
        ..Config::default()
    };
    let mut session = Session::default();
    prepare(&mut session, cfg).await;
    session
        .request(Operation::Get, vec![point(1)], 0, 3, 100)
        .unwrap();
    assert!(
        session
            .request(Operation::Get, vec![point(1)], 0, 3, 100)
            .is_err()
    );
    let (first, _) = receive(&sink).await;
    let (second, _) = receive(&sink).await;
    drain(&mut session).await;
    assert_eq!(
        session.traffic[0].bytes,
        (first.len() + second.len()) as u64
    );
    assert!(!session.responded && session.error.is_some());
    session
        .request(Operation::BulkWalk, vec![meter()], 0, 3, 100)
        .unwrap();
    receive(&sink).await;
    session.cancel();
    assert!(!session.busy);
    let agent = agent::spawn(0).await.unwrap();
    prepare(&mut session, config(&agent)).await;
    request(&mut session, Operation::Get, vec![point(2)]).await;
    sleep(Duration::from_millis(250)).await;
    session.update();
    assert_eq!(session.results[0].oid, point(2));
    assert!(session.error.is_none());
    assert_eq!(session.traffic.len(), 2);
}
