//! Synthetic UDP traffic. Every endpoint binds loopback and an ephemeral port.
use async_snmp::{
    Auth, AuthoritativeEngine, Client, LocalEngine, Retry, UdpClient, UsmConfig,
    notification::oids, oid,
};
use engine::snmp::{
    Config, SecurityLevel, Value, VarBind, Version,
    listener::{Listener, Notice, Reply},
};
use std::{
    fs,
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn config(level: Option<SecurityLevel>) -> Config {
    let socket = UdpSocket::bind((LOCAL, 0)).unwrap();
    Config {
        port: socket.local_addr().unwrap().port(),
        version: if level.is_some() {
            Version::V3
        } else {
            Version::V2c
        },
        level: level.unwrap_or(SecurityLevel::NoAuthNoPriv),
        username: "test-meter".into(),
        context: "lab".into(),
        auth_password: Uuid::new_v4().to_string(),
        priv_password: Uuid::new_v4().to_string(),
        ..Config::default()
    }
}

fn launch(cfg: &Config, dir: &Path) -> Listener {
    launch_at(cfg, dir, LOCAL)
}

fn launch_at(cfg: &Config, dir: &Path, local: IpAddr) -> Listener {
    let mut listener = Listener::default();
    listener.start(cfg.clone(), local, false, dir).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !listener.ready && listener.active() {
        listener.update(|_| panic!("unexpected event before ready"));
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    listener
}

async fn sender(cfg: &Config) -> UdpClient {
    let auth = match cfg.version {
        Version::V2c => Auth::v2c(cfg.community.clone()),
        Version::V3 => {
            let user = UsmConfig::new(cfg.username.clone());
            match cfg.level {
                SecurityLevel::NoAuthNoPriv => user,
                SecurityLevel::AuthNoPriv => user.auth(cfg.auth, &cfg.auth_password).unwrap(),
                SecurityLevel::AuthPriv => user
                    .auth_priv(
                        cfg.auth,
                        &cfg.auth_password,
                        cfg.privacy,
                        &cfg.priv_password,
                    )
                    .unwrap(),
            }
            .into()
        }
    };
    let mut builder = Client::builder(format!("{LOCAL}:{}", cfg.port), auth)
        .request_timeout(Duration::from_millis(500))
        .retry(Retry::fixed(0, Duration::ZERO).unwrap());
    if cfg.version == Version::V3 {
        let engine =
            AuthoritativeEngine::install(async_snmp::generate_engine_id().unwrap(), |_| {
                Ok::<(), std::convert::Infallible>(())
            })
            .unwrap();
        builder = builder
            .local_engine(LocalEngine::new(engine).unwrap())
            .notification_context_name(cfg.context.clone());
    }
    builder.connect().await.unwrap()
}

#[tokio::test]
async fn real_traps_and_informs_preserve_prefix_and_level() {
    for level in [
        None,
        Some(SecurityLevel::NoAuthNoPriv),
        Some(SecurityLevel::AuthNoPriv),
        Some(SecurityLevel::AuthPriv),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(level);
        let mut listener = launch(&cfg, dir.path());
        assert!(listener.ready, "{:?}", listener.error);
        let client = sender(&cfg).await;
        let oid = oid!(1, 3, 6, 1, 4, 1, 32473, 1, 0, 1);
        let field = VarBind::new(
            oid!(1, 3, 6, 1, 4, 1, 32473, 1, 3, 1, 0),
            Value::Integer(1001),
        );
        client
            .send_trap(&oid, 12, vec![field.clone()])
            .await
            .unwrap();
        client
            .send_inform(&oid, 13, vec![field.clone()])
            .await
            .unwrap();
        // A successful Inform can race stop. Its reserved entry must still be delivered.
        listener.stop();
        assert!(!listener.active() && !listener.ready && listener.error.is_none());
        assert!(
            listener
                .start(cfg.clone(), LOCAL, false, dir.path())
                .is_err()
        );
        let mut notices: Vec<Notice> = vec![];
        listener.update(|event| notices.push(event));
        assert_eq!(notices.len(), 2, "{level:?}");
        for (event, (reply, uptime)) in notices.iter().zip([(Reply::Trap, 12), (Reply::Sent, 13)]) {
            assert_eq!(event.source.ip(), LOCAL);
            assert_eq!(event.version, cfg.version);
            assert_eq!(event.level, level);
            assert_eq!(event.oid, oid);
            assert_eq!(event.reply, reply);
            assert!(event.bytes > 0 && !event.time.is_empty());
            assert_eq!(
                event.bindings,
                [
                    VarBind::new(oids::sys_uptime(), Value::TimeTicks(uptime)),
                    VarBind::new(oids::snmp_trap_oid(), Value::ObjectIdentifier(oid.clone())),
                    field.clone(),
                ]
            );
        }
        assert_eq!(listener.rejected + listener.dropped, 0);
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            usize::from(level.is_some())
        );
        UdpSocket::bind((LOCAL, cfg.port)).unwrap();
    }
}

#[tokio::test]
async fn full_queue_withholds_inform_response_and_drains_on_stop() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(None);
    let mut listener = launch(&cfg, dir.path());
    assert!(listener.ready);
    let client = sender(&cfg).await;
    for tick in 0..64 {
        client
            .send_inform(&oids::cold_start(), tick, vec![])
            .await
            .unwrap();
    }
    assert!(
        client
            .send_inform(&oids::cold_start(), 64, vec![])
            .await
            .is_err()
    );
    listener.stop();
    assert_eq!(listener.dropped, 1);
    let mut count = 0;
    listener.update(|event| {
        assert_eq!(event.reply, Reply::Sent);
        count += 1;
    });
    assert_eq!(count, 64);
}

#[tokio::test]
async fn mismatched_peer_community_or_usm_never_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let secure = Some(SecurityLevel::AuthPriv);
    for (level, mismatch) in [
        (None, "peer"),
        (None, "community"),
        (None, "v3"),
        (secure, "v2c"),
        (secure, "username"),
        (secure, "context"),
        (secure, "level"),
        (secure, "password"),
    ] {
        let mut cfg = config(level);
        let mut client_cfg = cfg.clone();
        match mismatch {
            "peer" => cfg.host = "192.0.2.1".into(),
            "community" => client_cfg.community = "other".into(),
            "v2c" => client_cfg.version = Version::V2c,
            "v3" => client_cfg.version = Version::V3,
            "username" => client_cfg.username = "different".into(),
            "context" => client_cfg.context = "elsewhere".into(),
            "level" => client_cfg.level = SecurityLevel::AuthNoPriv,
            "password" => client_cfg.auth_password = Uuid::new_v4().to_string(),
            _ => unreachable!(),
        }
        let mut listener = launch(&cfg, dir.path());
        assert!(listener.ready);
        let client = sender(&client_cfg).await;
        assert!(
            client
                .send_inform(&oids::warm_start(), 1, vec![])
                .await
                .is_err(),
            "{mismatch}"
        );
        listener.stop();
        listener.update(|_| panic!("accepted mismatched {mismatch}"));
        assert!(listener.rejected >= 1, "{mismatch}");
    }
}

#[test]
fn engine_identity_is_exclusive_persistent_and_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snmp-listener.engine");
    let cfg = config(Some(SecurityLevel::NoAuthNoPriv));
    let mut first = launch(&cfg, dir.path());
    assert!(first.ready);
    let other = config(Some(SecurityLevel::NoAuthNoPriv));
    assert!(launch(&other, dir.path()).error.is_some());
    first.stop();
    let original = fs::read(&path).unwrap();
    assert_eq!(&original[17..21], &1u32.to_be_bytes());
    let mut next = launch(&cfg, dir.path());
    assert!(next.ready);
    next.stop();
    let mut advanced = fs::read(&path).unwrap();
    assert_eq!(&original[..17], &advanced[..17]);
    assert_eq!(&advanced[17..21], &2u32.to_be_bytes());
    advanced[0] ^= 1;
    for broken in [advanced.as_slice(), &advanced[..4], &[]] {
        fs::write(&path, broken).unwrap();
        let failed = launch(&cfg, dir.path());
        assert!(failed.error.is_some() && !failed.ready);
        assert_eq!(fs::read(&path).unwrap(), broken);
    }
}

#[test]
fn reject_wildcards_hostnames_and_unconfirmed_external_bind() {
    let dir = tempfile::tempdir().unwrap();
    let mut listener = Listener::default();
    let mut cfg = config(None);
    for local in ["0.0.0.0", "192.0.2.1", "::1", "224.0.0.1"] {
        assert!(
            listener
                .start(cfg.clone(), local.parse().unwrap(), false, dir.path())
                .is_err()
        );
    }
    for peer in ["example.invalid", "0.0.0.0", "224.0.0.1", "::1"] {
        cfg.host = peer.into();
        assert!(
            listener
                .start(cfg.clone(), LOCAL, true, dir.path())
                .is_err()
        );
    }
    assert!(!listener.active());
}

#[tokio::test]
async fn malformed_and_missing_prefix_rejected_while_valid_traps_survive() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(None);
    let mut listener = launch(&cfg, dir.path());
    assert!(listener.ready);
    let mut busy_cfg = cfg.clone();
    busy_cfg.version = Version::V3;
    let busy = launch(&busy_cfg, dir.path());
    assert!(busy.error.as_ref().unwrap().contains("in use"));
    assert!(!dir.path().join("snmp-listener.engine").exists());

    let mirror = tokio::net::UdpSocket::bind((LOCAL, 0)).await.unwrap();
    let mut fixture = cfg.clone();
    fixture.port = mirror.local_addr().unwrap().port();
    let client = sender(&fixture).await;
    client
        .send_trap(&oids::warm_start(), 1, vec![])
        .await
        .unwrap();
    let mut data = [0; 1024];
    let (len, _) = tokio::time::timeout(Duration::from_secs(2), mirror.recv_from(&mut data))
        .await
        .unwrap()
        .unwrap();
    let addr = (LOCAL, cfg.port);
    mirror.send_to(&[0], addr).await.unwrap();
    let uptime_oid = [43, 6, 1, 2, 1, 1, 3, 0];
    let index = data[..len]
        .windows(uptime_oid.len())
        .position(|value| value == uptime_oid)
        .unwrap();
    data[index + 7] = 1;
    mirror.send_to(&data[..len], addr).await.unwrap();
    sender(&cfg)
        .await
        .send_inform(&oids::warm_start(), 2, vec![])
        .await
        .unwrap();
    listener.stop();
    assert_eq!(listener.rejected, 2);
    listener.update(|event| assert_eq!(event.reply, Reply::Sent));
}

#[tokio::test]
async fn ipv6_loopback_inform() {
    use std::net::Ipv6Addr;
    let local = Ipv6Addr::LOCALHOST;
    let socket = match UdpSocket::bind((local, 0)) {
        Ok(socket) => socket,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported
            ) || matches!(e.raw_os_error(), Some(97 | 47 | 10047)) =>
        {
            return;
        } // IPv6 disabled
        Err(e) => panic!("IPv6 bind failed: {e}"),
    };
    let addr = socket.local_addr().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config {
        host: local.to_string(),
        port: addr.port(),
        ..Config::default()
    };
    drop(socket);
    let mut listener = launch_at(&cfg, dir.path(), local.into());
    assert!(listener.ready);
    let client = Client::builder(addr.to_string(), Auth::v2c(cfg.community))
        .retry(Retry::fixed(0, Duration::ZERO).unwrap())
        .connect()
        .await
        .unwrap();
    client
        .send_inform(&oids::cold_start(), 1, vec![])
        .await
        .unwrap();
    listener.stop();
    let mut received = None;
    listener.update(|event| received = Some(event));
    let event = received.unwrap();
    assert_eq!(event.source.ip(), local);
    assert_eq!(event.reply, Reply::Sent);
}

#[test]
fn oversized_inform_sends_too_big_and_reports_disposition() {
    use async_snmp::{
        MessageSize, NotificationPdu,
        message::{MsgFlags, MsgGlobalData, ScopedPdu, V3Message},
        v3::UsmSecurityParams,
    };
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(Some(SecurityLevel::NoAuthNoPriv));
    launch(&cfg, dir.path()).stop();
    let id = fs::read(dir.path().join("snmp-listener.engine")).unwrap()[..17].to_vec();
    let mut listener = launch(&cfg, dir.path());
    assert!(listener.ready);
    let pdu = NotificationPdu::inform(
        async_snmp::Version::V3,
        31,
        2,
        &oids::cold_start(),
        vec![VarBind::new(
            oid!(1, 3, 6, 1, 4, 1, 32473, 1, 3, 8, 0),
            Value::OctetString(vec![b'x'; 512].into()),
        )],
    )
    .unwrap();
    let header = MsgGlobalData::new(
        3,
        MessageSize::new(484).unwrap(),
        MsgFlags::new(cfg.level, true),
    )
    .unwrap();
    let usm = UsmSecurityParams::new(id.clone(), 0, 0, cfg.username).unwrap();
    let request = V3Message::new(
        header,
        usm.encode().unwrap(),
        ScopedPdu::new(id, cfg.context, pdu.into_raw()),
    )
    .unwrap()
    .encode()
    .unwrap();
    let socket = UdpSocket::bind((LOCAL, 0)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    socket.connect((LOCAL, cfg.port)).unwrap();
    socket.send(&request).unwrap();
    let mut buffer = [0; 1024];
    let len = socket.recv(&mut buffer).unwrap();
    assert!(len <= 484);
    let reply = V3Message::decode(
        buffer[..len].to_vec().into(),
        async_snmp::DecodeConfig::DEFAULT,
    )
    .unwrap()
    .value;
    let pdu = reply.pdu().unwrap();
    assert_eq!(pdu.request_id(), 31);
    assert!(pdu.varbinds().is_empty());
    assert_eq!(
        pdu.error_fields(),
        Some((async_snmp::ErrorStatus::TooBig.as_i32(), 0))
    );
    listener.stop();
    listener.update(|_| panic!("oversized Inform was delivered"));
    assert_eq!(listener.rejected, 1);
    assert_eq!(listener.last_oversize, Some(Reply::TooBig));
}
