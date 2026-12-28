use super::{
    session::{Session, Shared},
    *,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use paho_mqtt as p;
use std::{
    collections::BTreeMap,
    io::Write,
    net::IpAddr,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const TICK: Duration = Duration::from_millis(15);
type Filters = BTreeMap<String, u8>;
type Request = (u64, Command);
enum Command {
    Subscribe(String, u8),
    Unsubscribe(String),
    Publish(Publication),
}

#[derive(Default)]
pub struct Client {
    session: Session,
    sender: Option<SyncSender<Request>>,
}

impl Client {
    pub fn start(&mut self, config: ClientConfig) -> Result<(), String> {
        config.validate()?;
        let (tx, rx) = mpsc::sync_channel(8);
        self.session
            .launch("MQTT client", move |s| run(s, config, rx))?;
        self.sender = Some(tx);
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        self.session.snapshot()
    }
    pub fn drain(&self) -> Vec<Event> {
        self.session.drain()
    }
    pub fn stop(&self) {
        self.session.stop()
    }

    fn send(&self, generation: Option<u64>, command: Command) -> Result<(), String> {
        let data = self.session.0.lock();
        let active = data.snapshot.generation;
        if data.snapshot.state != State::Running || generation.is_some_and(|g| g != active) {
            return Err("No longer connected to the selected session".into());
        }
        self.sender
            .as_ref()
            .ok_or("Disconnected")?
            .try_send((active, command))
            .map_err(|e| e.to_string())
    }
    pub fn publish(&self, generation: u64, message: Publication) -> Result<(), String> {
        message.validate()?;
        self.send(Some(generation), Command::Publish(message))
    }
    pub fn subscribe(&self, filter: String, qos: u8) -> Result<(), String> {
        validate_filter(&filter)?;
        if qos > 2 {
            return Err("QoS must be 0, 1 or 2".into());
        }
        self.send(None, Command::Subscribe(filter, qos))
    }
    pub fn unsubscribe(&self, filter: String) -> Result<(), String> {
        validate_filter(&filter)?;
        self.send(None, Command::Unsubscribe(filter))
    }
}

fn validate_filter(filter: &str) -> Result<(), String> {
    field(filter, "topic filter")?;
    let mut parts = filter.split('/').peekable();
    while let Some(part) = parts.next() {
        if filter.is_empty()
            || (part.contains('+') && part != "+")
            || (part.contains('#') && (part != "#" || parts.peek().is_some()))
        {
            return Err("Use + for one level and # only as the last whole level".into());
        }
    }
    Ok(())
}

impl ClientConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.port == 0
            || (self.host.parse::<IpAddr>().is_err()
                && (self.host.len() > 253
                    || self.host.trim_end_matches('.').split('.').any(|s| {
                        s.is_empty()
                            || s.len() > 63
                            || s.starts_with('-')
                            || s.ends_with('-')
                            || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })))
        {
            return Err("Use a bare host name or IP and port 1–65535".into());
        }
        if self.keep_alive == 0 {
            return Err("Keep alive must be at least one second".into());
        }
        if self.client_id.is_empty() {
            return Err("Client ID is required".into());
        }
        field(&self.client_id, "client ID")?;
        field(&self.username, "username")?;
        field(&self.password, "password")?;
        if !self.password.is_empty() && self.username.is_empty() {
            return Err("Enter a username for this password".into());
        }
        if self.transport.websocket() {
            path(&self.path)?;
        }
        if self.transport.secure() {
            self.tls.validate()?;
        }
        if let Some(will) = &self.will {
            will.validate()?;
            if will.payload.len() > u16::MAX as usize {
                return Err("Will payload exceeds 65535 bytes".into());
            }
        }
        Ok(())
    }

    fn uri(&self) -> String {
        let scheme = match self.transport {
            Transport::Tcp => "tcp",
            Transport::Tls => "ssl",
            Transport::Ws => "ws",
            Transport::Wss => "wss",
        };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let path = if self.transport.websocket() {
            self.path.as_str()
        } else {
            ""
        };
        format!("{scheme}://{host}:{}{path}", self.port)
    }
}

// Vendored OpenSSL cannot be assumed to know the platform certificate store.
// Keep the public roots available only for the lifetime of this client.
fn roots() -> Result<NamedTempFile, String> {
    let certs = rustls_native_certs::load_native_certs();
    if certs.certs.is_empty() {
        return Err("No system roots available. Select a CA file".into());
    }
    let mut file = NamedTempFile::new().map_err(err)?;
    for cert in certs.certs {
        writeln!(file, "-----BEGIN CERTIFICATE-----").map_err(err)?;
        for line in STANDARD.encode(cert).as_bytes().chunks(64) {
            file.write_all(line).map_err(err)?;
            writeln!(file).map_err(err)?;
        }
        writeln!(file, "-----END CERTIFICATE-----").map_err(err)?;
    }
    Ok(file)
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn wire(m: &Publication) -> p::Message {
    p::MessageBuilder::new()
        .topic(&m.topic)
        .payload(m.payload.clone())
        .qos(i32::from(m.qos))
        .retained(m.retain)
        .finalize()
}

fn options(
    c: &ClientConfig,
    version: p::MqttVersion,
    roots: Option<&NamedTempFile>,
) -> Result<p::ConnectOptions, String> {
    let mut builder = p::ConnectOptionsBuilder::with_mqtt_version(version);
    builder
        .keep_alive_interval(Duration::from_secs(c.keep_alive.into()))
        .connect_timeout(Duration::from_secs(3));
    if c.version == Version::V5 {
        let mut props = p::Properties::new();
        props
            .push_u32(p::PropertyCode::SessionExpiryInterval, c.session_expiry)
            .map_err(err)?;
        props
            .push_u32(
                p::PropertyCode::MaximumPacketSize,
                (MAX_PAYLOAD + 65536 + 32) as u32,
            )
            .map_err(err)?;
        builder.clean_start(c.clean).properties(props);
    } else {
        builder.clean_session(c.clean);
    }
    if !c.username.is_empty() {
        builder.user_name(&c.username);
    }
    if !c.password.is_empty() {
        builder.password(c.password.as_bytes());
    }
    if let Some(will) = &c.will {
        builder.will_message(wire(will));
    }
    if c.transport.secure() {
        let mut ssl = p::SslOptionsBuilder::new();
        ssl.disable_default_trust_store(true)
            .enable_server_cert_auth(true)
            .verify(true);
        let ca = roots.map_or_else(|| std::path::Path::new(&c.tls.ca), NamedTempFile::path);
        ssl.trust_store(ca).map_err(err)?;
        if !c.tls.cert.is_empty() {
            ssl.key_store(&c.tls.cert)
                .map_err(err)?
                .private_key(&c.tls.key)
                .map_err(err)?;
        }
        builder.ssl_options(ssl.finalize());
    }
    Ok(builder.finalize())
}

fn preview(value: &str) -> &str {
    &value[..value.floor_char_boundary(256)]
}

fn properties(p: &p::Properties) -> String {
    use p::PropertyCode::*;
    let mut text = String::new();
    if !p.is_empty() {
        for code in [
            ContentType,
            ResponseTopic,
            ReasonString,
            AssignedClientIdentifer,
        ] {
            if let Some(v) = p.get_string(code) {
                text += &format!(" {code:?}={:?}", preview(&v));
            }
        }
        for code in [
            MessageExpiryInterval,
            PayloadFormatIndicator,
            SubscriptionIdentifier,
            MaximumPacketSize,
            ReceiveMaximum,
            SessionExpiryInterval,
            RetainAvailable,
            MaximumQos,
            ServerKeepAlive,
        ] {
            if let Some(v) = p.get_int(code) {
                text += &format!(" {code:?}={}", v as u32);
            }
        }
        if let Some(bytes) = p.get_binary(CorrelationData) {
            text += &format!(" correlation={:02x?}", &bytes[..bytes.len().min(64)]);
        }
        for (key, value) in p.user_iter().take(16) {
            if text.len() >= 3072 {
                break;
            }
            text += &format!(" {:?}={:?}", preview(&key), preview(&value));
        }
    }
    text.truncate(text.floor_char_boundary(3584));
    text
}

fn wait(shared: &Shared, mut token: p::Token) -> Result<p::ServerResponse, String> {
    let start = Instant::now();
    loop {
        if let Some(result) = token.try_wait() {
            return result.map_err(|e| match e {
                p::Error::ReasonCode(code, props) => format!("{code:?}{}", properties(&props)),
                _ => e.to_string(),
            });
        }
        if shared.stopping() {
            return Err("Cancelled".into());
        }
        if start.elapsed() > Duration::from_secs(7) {
            return Err("MQTT operation timed out".into());
        }
        thread::sleep(TICK);
    }
}

fn callbacks(client: &p::AsyncClient, s: &Shared, g: u64) {
    let shared = s.clone();
    client.set_message_callback(move |_, message| {
        let Some(m) = message else { return };
        if m.payload().len() > MAX_PAYLOAD {
            shared.lock().snapshot.dropped += 1;
            shared.note(g, "Dropped payload over 1 MiB", true);
            return;
        }
        let msg = Publication {
            topic: m.topic().into(),
            payload: m.payload().to_vec(),
            qos: m.qos() as u8,
            retain: m.retained(),
        };
        shared.event(
            g,
            Direction::Rx,
            format!("PUBLISH{}", properties(m.properties())),
            false,
            Some(msg),
        );
    });
    let shared = s.clone();
    client.set_disconnected_callback(move |_, props, reason| {
        shared.note(
            g,
            format!("DISCONNECT {reason:?}{}", properties(&props)),
            reason.is_err(),
        );
    });
}

fn run(shared: Shared, c: ClientConfig, rx: Receiver<Request>) -> Result<(), String> {
    let roots = if c.transport.secure() && c.tls.ca.is_empty() {
        Some(roots()?)
    } else {
        None
    };
    let version = match c.version {
        Version::V311 => p::MqttVersion::V3_1_1,
        Version::V5 => p::MqttVersion::V5,
    };
    let mut filters = Filters::new();
    while !shared.stopping() {
        let g = shared.attempt();
        // Recreate the handle on reconnect so no queued or in-flight publish
        // can silently migrate to a newly connected session.
        let client = p::CreateOptionsBuilder::new()
            .server_uri(c.uri())
            .client_id(&c.client_id)
            .mqtt_version(version)
            .persistence(p::PersistenceType::None)
            .send_while_disconnected(false)
            .restore_messages(false)
            .create_client()
            .map_err(err)?;
        callbacks(&client, &shared, g);
        let opts = options(&c, version, roots.as_ref())?;
        shared.note(g, format!("CONNECT {:?} {}", c.version, c.uri()), false);
        let result = connected(&shared, g, &client, opts, &rx, &mut filters);
        if client.is_connected() {
            let _ = client.disconnect(None).wait_for(Duration::from_millis(800));
        }
        drop(client);
        if shared.stopping() {
            break;
        }
        let reason = result.err().unwrap_or_else(|| "Connection lost".into());
        if !c.reconnect {
            return Err(reason);
        }
        shared.note(g, format!("{reason}. Reconnecting"), true);
        {
            let mut data = shared.lock();
            if data.snapshot.state == State::Stopping {
                break;
            }
            data.snapshot.state = State::Starting;
            data.snapshot.detail = format!("{reason}. Reconnecting");
        }
        for _ in 0..50 {
            if shared.stopping() {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
    }
    Ok(())
}

fn connected(
    s: &Shared,
    g: u64,
    client: &p::AsyncClient,
    opts: p::ConnectOptions,
    rx: &Receiver<Request>,
    filters: &mut Filters,
) -> Result<(), String> {
    // A Paho connect token owns a client reference until the native
    // completion callback returns. Dropping the worker's handle first can
    // make that callback destroy its own client and deadlock Paho. Let the
    // short CONNECT deadline finish on this background worker even on Stop.
    let response = client
        .connect(opts)
        .wait()
        .map_err(|e| format!("CONNECT failed: {e}"))?;
    if s.stopping() {
        return Ok(());
    }
    let present = response
        .connect_response()
        .is_some_and(|r| r.session_present);
    let detail = format!(
        "CONNACK {:?} session present={present}{}",
        response.reason_code(),
        properties(response.properties())
    );
    s.note(g, &detail, response.reason_code().is_err());
    if response.reason_code().is_err() {
        return Err(detail);
    }
    if !present {
        for (topic, qos) in filters.clone() {
            execute(s, g, client, Command::Subscribe(topic, qos), filters)?;
        }
    }
    s.lock().snapshot.subscriptions = filters.keys().cloned().collect();
    s.running(detail);
    while !s.stopping() && client.is_connected() {
        match rx.recv_timeout(TICK) {
            Ok((generation, cmd)) if generation == g && !s.stopping() && client.is_connected() => {
                execute(s, g, client, cmd, filters)?
            }
            Ok(_) => s.note(g, "Discarded command from previous session", true),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(())
}

fn execute(
    s: &Shared,
    g: u64,
    client: &p::AsyncClient,
    cmd: Command,
    filters: &mut Filters,
) -> Result<(), String> {
    let (token, action, topic, qos, message) = match cmd {
        Command::Publish(m) => {
            let action = ["QoS 0 sent", "PUBACK", "PUBCOMP"][m.qos as usize];
            (
                client.publish(wire(&m)).into(),
                action,
                String::new(),
                None,
                Some(m),
            )
        }
        Command::Subscribe(topic, qos) => {
            if filters.len() >= 256 && !filters.contains_key(&topic) {
                s.note(g, "At most 256 active subscriptions", true);
                return Ok(());
            }
            (
                client.subscribe(&topic, i32::from(qos)),
                "SUBACK",
                topic,
                Some(qos),
                None,
            )
        }
        Command::Unsubscribe(topic) => (client.unsubscribe(&topic), "UNSUBACK", topic, None, None),
    };
    let (detail, error) = match wait(s, token) {
        Ok(ack) => {
            let granted = ack.subscribe_response();
            let failed =
                ack.reason_code().is_err() || granted.is_some_and(|v| !(0..=2).contains(&v));
            if failed && qos.is_some() {
                filters.remove(&topic);
                s.lock().snapshot.subscriptions = filters.keys().cloned().collect();
            }
            if !failed && message.is_none() {
                if let Some(qos) = qos {
                    filters.insert(topic.clone(), qos);
                } else {
                    filters.remove(&topic);
                }
                s.lock().snapshot.subscriptions = filters.keys().cloned().collect();
            }
            let grant = granted.map_or(String::new(), |n| format!(" grant={n}"));
            (
                format!(
                    "{action} {topic} {:?}{grant}{}",
                    ack.reason_code(),
                    properties(ack.properties())
                ),
                failed,
            )
        }
        Err(e) if e == "MQTT operation timed out" => {
            return Err(format!("{action} timed out, delivery unknown"));
        }
        Err(e) => (format!("{action} {topic} failed: {e}"), true),
    };
    s.event(g, Direction::Tx, detail, error, message);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate_before_queueing() {
        for host in [
            "",
            "ws://127.0.0.1",
            "a:1883",
            "a/b",
            "a\r\n",
            "a@localhost",
        ] {
            assert!(
                ClientConfig {
                    host: host.into(),
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
        for filter in ["", "a/#/b", "a#", "+b", "x\0"] {
            assert!(validate_filter(filter).is_err());
        }
        for filter in ["+/a/#", "$SYS/#", "/+"] {
            validate_filter(filter).unwrap();
        }
        for path in ["mqtt", "/mqtt?q", "/mqtt\r\n"] {
            assert!(
                ClientConfig {
                    transport: Transport::Ws,
                    path: path.into(),
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
        let mut m = Publication {
            topic: "a".into(),
            payload: vec![0; MAX_PAYLOAD],
            ..Default::default()
        };
        m.validate().unwrap();
        assert!(Client::default().publish(0, m.clone()).is_err());
        m.payload.push(0);
        assert!(m.validate().is_err());
        m.payload.clear();
        m.topic = "a/#".into();
        assert!(m.validate().is_err());
    }

    #[test]
    fn event_limits_and_generations() {
        let session = Session::default();
        let g = session.0.attempt();
        for _ in 0..300 {
            session.0.note(g, "status", false);
        }
        assert_eq!(session.snapshot().dropped, 44);
        assert_eq!(session.drain().len(), 256);
        for _ in 0..5 {
            session.0.event(
                g,
                Direction::Rx,
                "message".into(),
                false,
                Some(Publication {
                    topic: "a".into(),
                    payload: vec![0; MAX_PAYLOAD],
                    ..Default::default()
                }),
            );
        }
        assert_eq!(session.drain().len(), 3);
        assert_eq!(session.snapshot().dropped, 46);
        session.0.attempt();
        session.0.note(g, "late", false);
        assert!(session.drain().is_empty());
    }
}
