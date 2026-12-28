use super::{
    session::{Session, Shared},
    *,
};
use mqtt5::broker::{
    self as mqtt, StorageBackend as _,
    config::{StorageBackend, StorageConfig, TlsConfig, WebSocketConfig},
};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

#[derive(Default)]
pub struct Broker(Session);

impl Broker {
    pub fn start(&mut self, config: BrokerConfig) -> Result<(), String> {
        config.validate()?;
        self.0.launch("MQTT broker", move |shared| {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(err)?;
            let result = runtime.block_on(run(shared, config));
            runtime.shutdown_timeout(Duration::from_millis(500));
            result
        })
    }
    pub fn stop(&self) {
        self.0.stop()
    }
    pub fn snapshot(&self) -> Snapshot {
        self.0.snapshot()
    }
    pub fn drain(&self) -> Vec<Event> {
        self.0.drain()
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl BrokerConfig {
    fn addresses(&self) -> Result<[Option<SocketAddr>; 4], String> {
        let ip = self
            .bind
            .parse::<IpAddr>()
            .map_err(|_| "Use an explicit IP address for the broker")?;
        Ok([self.tcp, self.tls_port, self.ws, self.wss]
            .map(|p| p.map(|port| SocketAddr::new(ip, port))))
    }

    pub fn validate(&self) -> Result<(), String> {
        let addresses = self.addresses()?;
        let mut ports = Vec::new();
        for address in addresses.into_iter().flatten() {
            if address.port() == 0 || ports.contains(&address.port()) {
                return Err("Choose distinct listener ports in 1–65535".into());
            }
            if !address.ip().is_loopback() && self.username.is_empty() && !self.allow_anonymous_lan
            {
                return Err(
                    "LAN listeners need credentials or anonymous isolated lab confirmation".into(),
                );
            }
            ports.push(address.port());
        }
        if ports.is_empty() {
            return Err("Select at least one listener".into());
        }
        field(&self.username, "username")?;
        field(&self.password, "password")?;
        if self.username.is_empty() != self.password.is_empty() {
            return Err("Enter both username and password".into());
        }
        if self.tls_port.is_some() || self.wss.is_some() {
            self.tls.validate()?;
            if self.tls.cert.is_empty() {
                return Err("TLS listeners need a certificate and private key".into());
            }
            if self.require_client_cert && self.tls.ca.is_empty() {
                return Err("Client certificate verification needs a CA".into());
            }
        } else if self.require_client_cert {
            return Err("Enable TLS or WSS to verify client certificates".into());
        }
        if self.ws.is_some() || self.wss.is_some() {
            path(&self.path)?;
            if self
                .origins
                .iter()
                .any(|o| o.is_empty() || o.bytes().any(|b| !b.is_ascii_graphic()))
            {
                return Err("Enter an exact WebSocket origin per item".into());
            }
        }
        Ok(())
    }

    fn websocket(&self, address: SocketAddr, tls: bool) -> WebSocketConfig {
        let mut config = WebSocketConfig::new()
            .with_bind_address(address)
            .with_path(self.path.clone())
            .with_tls(tls);
        if !self.origins.is_empty() {
            config = config.with_allowed_origins(self.origins.clone());
        }
        config
    }

    async fn build(&self, events: Arc<Events>) -> Result<mqtt::MqttBroker, String> {
        let expected = self.addresses()?;
        let [tcp, tls, ws, wss] = expected;
        // Memory storage supports reconnecting sessions. Never use mqtt5's default File backend.
        let storage = StorageConfig::new()
            .with_backend(StorageBackend::Memory)
            .with_max_queued_messages_per_client(64)
            .with_max_queued_bytes_per_client(4 * MAX_PAYLOAD);
        let mut config = mqtt::BrokerConfig::new()
            .with_bind_addresses(tcp.into_iter().collect())
            .with_storage(storage)
            .with_max_clients(64)
            .with_max_pending_connections(32)
            .with_client_channel_capacity(32)
            .with_max_packet_size(MAX_PAYLOAD + 65536 + 32)
            .with_max_subscriptions_per_client(256)
            .with_max_retained_messages(256)
            .with_max_retained_message_size(MAX_PAYLOAD)
            .with_sys_topics_enabled(false)
            .with_event_handler(events);
        if tls.is_some() || wss.is_some() {
            // WSS shares the TLS material, but must not implicitly open port 8883.
            let mut security =
                TlsConfig::new(self.tls.cert.clone().into(), self.tls.key.clone().into())
                    .with_bind_addresses(tls.into_iter().collect());
            if self.require_client_cert {
                security = security
                    .with_ca_file(self.tls.ca.clone().into())
                    .with_require_client_cert(true);
            }
            config = config.with_tls(security);
        }
        if let Some(address) = ws {
            config = config.with_websocket(self.websocket(address, false));
        }
        if let Some(address) = wss {
            config = config.with_websocket_tls(self.websocket(address, true));
        }
        let mut broker = mqtt::MqttBroker::with_config(config).await.map_err(err)?;
        // mqtt5 silently disables non-TCP listeners on bind failure. Do not
        // start accepting until the whole requested set is present.
        let actual = [
            broker.local_addr(),
            broker.tls_local_addr(),
            broker.ws_local_addr(),
            broker.ws_tls_local_addr(),
        ];
        if actual != expected {
            return Err(format!(
                "Listener bind failed. Requested {expected:?}, bound {actual:?}. All closed"
            ));
        }
        if !self.username.is_empty() {
            let provider = mqtt::PasswordAuthProvider::new();
            provider
                .add_user(&self.username, &self.password)
                .map_err(err)?;
            broker = broker.with_auth_provider(Arc::new(provider));
        }
        Ok(broker)
    }
}

async fn run(shared: Shared, c: BrokerConfig) -> Result<(), String> {
    let generation = shared.lock().snapshot.generation;
    if shared.stopping() {
        return Ok(());
    }
    let events = Arc::new(Events {
        shared: shared.clone(),
        generation,
        storage: OnceLock::new(),
        router: OnceLock::new(),
        retained: Mutex::default(),
    });
    let mut broker = c.build(events.clone()).await?;
    let router = broker.router();
    let _ = events.router.set(Arc::downgrade(&router));
    if let Some(storage) = broker.storage() {
        let _ = events.storage.set(storage);
    }
    if shared.stopping() {
        return Ok(());
    }
    let stop = broker.shutdown_handle();
    let mut ready = broker.ready_receiver();
    let task = broker.run();
    tokio::pin!(task);
    let mut startup = true;
    let mut tick = tokio::time::interval(Duration::from_millis(25));
    let mut expiry = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            done = &mut task => return done.map_err(err),
            changed = ready.changed(), if startup => {
                changed.map_err(err)?;
                startup = false;
                let addresses = c.addresses()?.into_iter().flatten()
                    .map(|a| a.to_string()).collect::<Vec<_>>();
                let detail = format!("Listening on {}", addresses.join(", "));
                shared.note(generation, &detail, false);
                shared.running(detail);
            }
            _ = expiry.tick() => events.check_expiry(&router).await,
            _ = tick.tick() => {
                if shared.stopping() {
                    stop.shutdown();
                    if let Ok(done) = tokio::time::timeout(Duration::from_secs(1), &mut task).await {
                        done.map_err(err)?;
                    }
                    return Ok(());
                }
            }
        }
    }
}

struct Events {
    shared: Shared,
    generation: u64,
    storage: OnceLock<Arc<mqtt::DynamicStorage>>,
    router: OnceLock<Weak<mqtt::router::MessageRouter>>,
    retained: Mutex<BTreeMap<Arc<str>, String>>,
}

impl Events {
    async fn check_expiry(&self, router: &mqtt::router::MessageRouter) {
        let topics = self
            .retained
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for topic in topics {
            if !router.has_retained_message(&topic).await {
                let mut rows = self.retained.lock().unwrap();
                rows.remove(&topic);
                self.shared.lock().snapshot.retained = rows.values().cloned().collect();
            }
        }
    }

    fn subscription(&self, id: &str, topic: &str, qos: Option<u8>) {
        let prefix = format!("{id:?} · {topic:?} · ");
        let mut data = self.shared.lock();
        data.snapshot
            .subscriptions
            .retain(|v| !v.starts_with(&prefix));
        if let Some(qos) = qos {
            if data.snapshot.subscriptions.len() < 256 {
                data.snapshot
                    .subscriptions
                    .push(format!("{prefix}QoS {qos}"));
            } else {
                data.snapshot.dropped += 1;
            }
        }
    }
}

type Response<'a, T = ()> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl mqtt::BrokerEventHandler for Events {
    fn on_client_connect(&self, e: mqtt::ClientConnectEvent) -> Response<'_> {
        let mut data = self.shared.lock();
        if !data
            .snapshot
            .clients
            .iter()
            .any(|id| id == e.client_id.as_ref())
        {
            data.snapshot.clients.push(e.client_id.to_string());
        }
        drop(data);
        self.shared.note(
            self.generation,
            format!(
                "CONNECT {} clean={} expiry={}",
                e.client_id, e.clean_start, e.session_expiry_interval
            ),
            false,
        );
        Box::pin(async move {
            if !e.clean_start
                && let Some(storage) = self.storage.get()
                && let Ok(Some(session)) = storage.get_session(&e.client_id).await
            {
                for (key, sub) in session.subscriptions {
                    self.subscription(&e.client_id, &key.topic_filter, Some(sub.qos as u8));
                }
            }
        })
    }
    fn on_client_disconnect(&self, e: mqtt::ClientDisconnectEvent) -> Response<'_> {
        self.shared.note(
            self.generation,
            format!("DISCONNECT {} {:?}", e.client_id, e.reason),
            e.unexpected,
        );
        Box::pin(async move {
            // A replacement may already own this ID when the old socket closes.
            if let Some(router) = self.router.get().and_then(Weak::upgrade)
                && router.is_connected(&e.client_id).await
            {
                return;
            }
            let mut data = self.shared.lock();
            data.snapshot
                .clients
                .retain(|id| id != e.client_id.as_ref());
            let prefix = format!("{:?} · ", e.client_id);
            data.snapshot
                .subscriptions
                .retain(|v| !v.starts_with(&prefix));
        })
    }
    fn on_client_subscribe(&self, e: mqtt::ClientSubscribeEvent) -> Response<'_> {
        use mqtt::SubAckReasonCode::*;
        for item in e.subscriptions {
            let granted = match item.result {
                GrantedQoS0 => Some(0),
                GrantedQoS1 => Some(1),
                GrantedQoS2 => Some(2),
                _ => None,
            };
            if granted.is_some() {
                self.subscription(&e.client_id, &item.topic_filter, granted);
            }
            self.shared.note(
                self.generation,
                format!(
                    "SUBACK {} {} {:?}",
                    e.client_id, item.topic_filter, item.result
                ),
                granted.is_none(),
            );
        }
        Box::pin(async {})
    }
    fn on_client_unsubscribe(&self, e: mqtt::ClientUnsubscribeEvent) -> Response<'_> {
        for topic in e.topic_filters {
            self.subscription(&e.client_id, &topic, None);
            self.shared.note(
                self.generation,
                format!("UNSUBACK {} {topic}", e.client_id),
                false,
            );
        }
        Box::pin(async {})
    }
    fn on_client_publish(&self, e: mqtt::ClientPublishEvent) -> Response<'_, mqtt::PublishAction> {
        if e.payload.len() > MAX_PAYLOAD {
            self.shared.lock().snapshot.dropped += 1;
            self.shared.note(
                self.generation,
                "Discarded broker publication over 1 MiB",
                true,
            );
            return Box::pin(async { mqtt::PublishAction::Handled });
        }
        let mut detail = format!("PUBLISH from {}", e.client_id);
        if let Some(id) = e.packet_id {
            detail += &format!(" packet {id}");
        }
        if let Some(reply) = e.response_topic {
            detail += &format!(" response={reply}");
        }
        if let Some(bytes) = e.correlation_data {
            detail += &format!(" correlation={:02x?}", &bytes[..bytes.len().min(64)]);
        }
        self.shared.event(
            self.generation,
            Direction::Rx,
            detail,
            false,
            Some(Publication {
                topic: e.topic.to_string(),
                payload: e.payload.to_vec(),
                qos: e.qos as u8,
                retain: e.retain,
            }),
        );
        Box::pin(async { mqtt::PublishAction::Continue })
    }
    fn on_retained_set(&self, e: mqtt::RetainedSetEvent) -> Response<'_> {
        let mut rows = self.retained.lock().unwrap();
        if e.cleared {
            rows.remove(&e.topic);
        } else if rows.len() < 256 || rows.contains_key(&e.topic) {
            let bytes = &e.payload[..e.payload.len().min(80)];
            let preview = match std::str::from_utf8(bytes) {
                Ok(text) => format!("{text:?}"),
                Err(_) => format!("{bytes:02X?}"),
            };
            let row = format!(
                "{} · QoS {} · {} B · {preview}",
                e.topic,
                e.qos as u8,
                e.payload.len()
            );
            rows.insert(e.topic.clone(), row);
        }
        self.shared.lock().snapshot.retained = rows.values().cloned().collect();
        drop(rows);
        self.shared.note(
            self.generation,
            format!(
                "Retained {} {}",
                if e.cleared { "cleared" } else { "set" },
                e.topic
            ),
            false,
        );
        Box::pin(async {})
    }
    fn on_message_delivered(&self, e: mqtt::MessageDeliveredEvent) -> Response<'_> {
        self.shared.event(
            self.generation,
            Direction::Tx,
            format!(
                "Delivered to {} packet {} {:?}",
                e.client_id, e.packet_id, e.qos
            ),
            false,
            None,
        );
        Box::pin(async {})
    }
}
