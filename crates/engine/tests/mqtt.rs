//! Local MQTT integration checks. TLS fixtures are generated in a private temporary directory.
use engine::mqtt::*;
use std::{
    net::TcpListener,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

fn eventually(mut predicate: impl FnMut() -> bool) {
    let start = Instant::now();
    while !predicate() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "MQTT state timeout"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

// Each case releases temporary reservations before binding the actual listeners.
// Serialize those gaps so a second fixture cannot select the same ephemeral port.
static LAB: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn ports() -> [u16; 4] {
    let sockets = [(); 4].map(|_| TcpListener::bind(("127.0.0.1", 0)).unwrap());
    sockets.map(|s| s.local_addr().unwrap().port())
}

struct Lab(TempDir);
impl Lab {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let openssl = |args: &str| {
            let out = Command::new("openssl")
                .args(args.split_whitespace())
                .current_dir(dir.path())
                .output()
                .expect("openssl is required for MQTT TLS fixtures");
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        openssl(
            "req -newkey rsa:2048 -nodes -x509 -days 1 -subj /CN=Lab -out ca.crt -keyout ca.key",
        );
        for name in ["server", "client"] {
            openssl(&format!(
                "req -newkey rsa:2048 -nodes -subj /CN={name} -out {name}.csr -keyout {name}.key"
            ));
            std::fs::write(
                dir.path().join("ext"),
                format!("subjectAltName=IP:127.0.0.1\nextendedKeyUsage={name}Auth\n"),
            )
            .unwrap();
            openssl(&format!(
                "x509 -req -days 1 -in {name}.csr -CA ca.crt -CAkey ca.key -CAcreateserial -out {name}.crt -extfile ext"
            ));
            if name == "server" {
                openssl(
                    "x509 -req -days 0 -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -out expired.crt -extfile ext",
                );
            }
        }
        Self(dir)
    }
    fn tls(&self, name: &str) -> Tls {
        let file = |s: &str| self.0.path().join(s).to_str().unwrap().to_owned();
        Tls {
            ca: file("ca.crt"),
            cert: file(&format!("{name}.crt")),
            key: file(&format!("{name}.key")),
        }
    }
}

fn serve(cfg: BrokerConfig) -> Broker {
    let mut b = Broker::default();
    b.start(cfg).unwrap();
    eventually(|| {
        let s = b.snapshot();
        assert_ne!(s.state, State::Failed, "{}", s.detail);
        s.state == State::Running
    });
    b
}

fn connect(cfg: ClientConfig) -> Client {
    let mut c = Client::default();
    c.start(cfg).unwrap();
    eventually(|| {
        let s = c.snapshot();
        assert_ne!(s.state, State::Failed, "{}", s.detail);
        s.state == State::Running
    });
    c
}

fn rejected(cfg: ClientConfig) {
    let mut c = Client::default();
    c.start(cfg).unwrap();
    eventually(|| {
        let s = c.snapshot();
        assert_ne!(s.state, State::Running, "{}", s.detail);
        s.state == State::Failed
    });
}

fn send(c: &Client, payload: &[u8], qos: u8, retain: bool) {
    c.publish(
        c.snapshot().generation,
        Publication {
            topic: "lab/value".into(),
            qos,
            retain,
            payload: payload.into(),
        },
    )
    .unwrap();
}

fn receive(c: &Client, payload: &[u8], retain: bool) {
    eventually(|| {
        c.drain().into_iter().any(|e| {
            e.direction == Direction::Rx
                && e.message
                    .is_some_and(|m| m.payload == payload && m.retain == retain)
        })
    });
}

#[test]
fn every_listener_set_and_cross_transport_routing() {
    let _guard = LAB.lock().unwrap_or_else(|e| e.into_inner());
    let lab = Lab::new();
    for mask in 1..16 {
        let [tcp, tls, ws, wss] = ports();
        let cfg = BrokerConfig {
            tcp: (mask & 1 != 0).then_some(tcp),
            tls_port: (mask & 2 != 0).then_some(tls),
            ws: (mask & 4 != 0).then_some(ws),
            wss: (mask & 8 != 0).then_some(wss),
            tls: lab.tls("server"),
            ..Default::default()
        };
        let b = serve(cfg.clone());
        let mut clients = Vec::new();
        for (transport, port) in [
            (Transport::Tcp, cfg.tcp),
            (Transport::Tls, cfg.tls_port),
            (Transport::Ws, cfg.ws),
            (Transport::Wss, cfg.wss),
        ] {
            let Some(port) = port else { continue };
            for version in [Version::V311, Version::V5] {
                let c = connect(ClientConfig {
                    port,
                    transport,
                    version,
                    tls: Tls {
                        ca: cfg.tls.ca.clone(),
                        ..Default::default()
                    },
                    ..Default::default()
                });
                c.subscribe("lab/+".into(), 2).unwrap();
                eventually(|| !c.snapshot().subscriptions.is_empty());
                clients.push(c);
            }
        }
        eventually(|| {
            b.snapshot().subscriptions.len() == clients.len()
                && b.snapshot().clients.len() == clients.len()
        });
        for qos in 0..=2 {
            send(clients.last().unwrap(), &[mask, qos, 255], qos, false);
            for c in &clients {
                receive(c, &[mask, qos, 255], false);
            }
        }
        drop(clients);
        drop(b);
        for port in [tcp, tls, ws, wss] {
            TcpListener::bind(("127.0.0.1", port)).unwrap();
        }
    }
}

#[test]
fn validation_partial_bind_and_recovery() {
    let _guard = LAB.lock().unwrap_or_else(|e| e.into_inner());
    let [tcp, ws, ..] = ports();
    let mut cfg = BrokerConfig {
        tcp: Some(tcp),
        ws: Some(ws),
        bind: "0.0.0.0".into(),
        ..Default::default()
    };
    assert!(cfg.validate().is_err());
    cfg.allow_anonymous_lan = true;
    cfg.validate().unwrap();
    cfg.allow_anonymous_lan = false;
    cfg.username = "user".into();
    assert!(cfg.validate().is_err());
    cfg.password = "fixture".into();
    cfg.validate().unwrap();
    cfg.bind = "127.0.0.1".into();
    cfg.ws = Some(tcp);
    assert!(cfg.validate().is_err());
    cfg.ws = Some(ws);
    let busy = TcpListener::bind(("127.0.0.1", ws)).unwrap();
    let mut b = Broker::default();
    b.start(cfg.clone()).unwrap();
    eventually(|| b.snapshot().state == State::Failed);
    TcpListener::bind(("127.0.0.1", tcp)).unwrap();
    drop(busy);
    b.start(cfg.clone()).unwrap();
    eventually(|| b.snapshot().state == State::Running);
    rejected(ClientConfig {
        port: tcp,
        ..Default::default()
    });
    rejected(ClientConfig {
        port: tcp,
        username: cfg.username.clone(),
        password: "wrong".into(),
        version: Version::V5,
        ..Default::default()
    });
    let _c = connect(ClientConfig {
        port: tcp,
        username: cfg.username,
        password: cfg.password,
        ..Default::default()
    });
    b.stop();
    eventually(|| b.snapshot().state == State::Idle);
}

#[test]
fn tls_identity_client_certificates_and_ws_policy() {
    let _guard = LAB.lock().unwrap_or_else(|e| e.into_inner());
    let [tls, wss, ws, _] = ports();
    let lab = Lab::new();
    let cfg = BrokerConfig {
        tcp: None,
        tls_port: Some(tls),
        wss: Some(wss),
        ws: Some(ws),
        origins: vec![format!("https://127.0.0.1:{wss}")],
        path: "/lab".into(),
        tls: lab.tls("server"),
        require_client_cert: true,
        ..Default::default()
    };
    let b = serve(cfg.clone());
    for (transport, port) in [(Transport::Tls, tls), (Transport::Wss, wss)] {
        let config = ClientConfig {
            transport,
            port,
            path: "/lab".into(),
            tls: lab.tls("client"),
            ..Default::default()
        };
        rejected(ClientConfig {
            tls: Tls {
                ca: config.tls.ca.clone(),
                ..Default::default()
            },
            ..config.clone()
        });
        rejected(ClientConfig {
            tls: Tls {
                ca: String::new(),
                ..config.tls.clone()
            },
            ..config.clone()
        });
        rejected(ClientConfig {
            host: "localhost".into(),
            ..config.clone()
        });
        if transport.websocket() {
            rejected(ClientConfig {
                path: "/other".into(),
                ..config.clone()
            });
        }
        drop(connect(config));
    }
    rejected(ClientConfig {
        transport: Transport::Ws,
        port: ws,
        path: "/lab".into(),
        ..Default::default()
    });
    drop(b);
    let mut expired = cfg;
    expired.tls.cert = lab.tls("expired").cert;
    let _broker = serve(expired);
    for (transport, port) in [(Transport::Tls, tls), (Transport::Wss, wss)] {
        rejected(ClientConfig {
            transport,
            port,
            path: "/lab".into(),
            tls: lab.tls("client"),
            ..Default::default()
        });
    }
}

#[test]
fn retained_delete_inspection_reconnect_and_stale_publish() {
    let _guard = LAB.lock().unwrap_or_else(|e| e.into_inner());
    let port = ports()[0];
    let cfg = BrokerConfig {
        tcp: Some(port),
        ..Default::default()
    };
    let b = serve(cfg.clone());
    let publisher = connect(ClientConfig {
        port,
        ..Default::default()
    });
    send(&publisher, b"old", 1, true);
    eventually(|| {
        b.snapshot()
            .retained
            .iter()
            .any(|s| s.contains("lab/value") && s.contains("old"))
    });
    let c = connect(ClientConfig {
        port,
        reconnect: true,
        version: Version::V5,
        ..Default::default()
    });
    let first = c.snapshot().generation;
    c.subscribe("lab/#".into(), 2).unwrap();
    receive(&c, b"old", true);
    send(&publisher, b"", 1, true);
    receive(&c, b"", false);
    eventually(|| b.snapshot().retained.is_empty());
    c.unsubscribe("lab/#".into()).unwrap();
    eventually(|| c.snapshot().subscriptions.is_empty() && b.snapshot().subscriptions.is_empty());
    c.subscribe("lab/+".into(), 2).unwrap();
    eventually(|| !c.snapshot().subscriptions.is_empty());
    drop(publisher);
    drop(b);
    eventually(|| c.snapshot().state == State::Starting);
    let _b = serve(cfg);
    eventually(|| c.snapshot().state == State::Running && c.snapshot().generation != first);
    assert!(
        c.publish(
            first,
            Publication {
                topic: "lab/value".into(),
                ..Default::default()
            }
        )
        .is_err()
    );
    send(&c, b"new", 2, false);
    receive(&c, b"new", false);
}

#[test]
fn persistent_session_and_duplicate_id() {
    let _guard = LAB.lock().unwrap_or_else(|e| e.into_inner());
    let port = ports()[0];
    let b = serve(BrokerConfig {
        tcp: Some(port),
        ..Default::default()
    });
    let cfg = ClientConfig {
        version: Version::V5,
        port,
        clean: false,
        session_expiry: 300,
        ..Default::default()
    };
    let first = connect(cfg.clone());
    first.subscribe("lab/#".into(), 2).unwrap();
    eventually(|| !b.snapshot().subscriptions.is_empty());
    drop(first);
    eventually(|| b.snapshot().clients.is_empty());
    let second = connect(cfg.clone());
    eventually(|| b.snapshot().subscriptions.len() == 1);
    let third = connect(cfg.clone());
    eventually(|| second.snapshot().state == State::Failed);
    assert_eq!(b.snapshot().clients, [cfg.client_id]);
    send(&third, b"resumed", 1, false);
    receive(&third, b"resumed", false);
}

#[test]
fn stalled_connect_can_stop_or_time_out() {
    let _guard = LAB.lock().unwrap_or_else(|e| e.into_inner());
    for stop in [true, false] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut c = Client::default();
        let port = listener.local_addr().unwrap().port();
        c.start(ClientConfig {
            port,
            ..Default::default()
        })
        .unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut socket = None;
        eventually(|| {
            socket = listener.accept().ok();
            socket.is_some()
        });
        if stop {
            let start = Instant::now();
            c.stop();
            assert!(start.elapsed() < Duration::from_millis(250));
            eventually(|| c.snapshot().state == State::Idle);
            assert!(start.elapsed() < Duration::from_secs(8));
        } else {
            eventually(|| c.snapshot().state == State::Failed);
            assert!(c.snapshot().detail.contains("CONNECT"));
        }
    }
}
