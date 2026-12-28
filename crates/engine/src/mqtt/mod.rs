//! Independent, in-memory MQTT lab sessions.
pub const MAX_PAYLOAD: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Version {
    #[default]
    V311,
    V5,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Transport {
    #[default]
    Tcp,
    Tls,
    Ws,
    Wss,
}
impl Transport {
    pub fn default_port(self) -> u16 {
        match self {
            Self::Tcp => 1883,
            Self::Tls => 8883,
            Self::Ws => 8083,
            Self::Wss => 8084,
        }
    }
    pub fn secure(self) -> bool {
        matches!(self, Self::Tls | Self::Wss)
    }
    pub fn websocket(self) -> bool {
        matches!(self, Self::Ws | Self::Wss)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Publication {
    pub topic: String,
    pub payload: Vec<u8>,
    pub qos: u8,
    pub retain: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Tls {
    pub ca: String,
    pub cert: String,
    pub key: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ClientConfig {
    pub host: String,
    pub port: u16,
    pub transport: Transport,
    pub version: Version,
    pub path: String,
    pub client_id: String,
    pub username: String,
    pub password: String,
    pub keep_alive: u16,
    pub clean: bool,
    pub session_expiry: u32,
    pub will: Option<Publication>,
    pub reconnect: bool,
    pub tls: Tls,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 1883,
            transport: Transport::Tcp,
            version: Version::V311,
            path: "/mqtt".into(),
            client_id: format!("eps-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),
            username: String::new(),
            password: String::new(),
            keep_alive: 60,
            clean: true,
            session_expiry: 0,
            will: None,
            reconnect: false,
            tls: Tls::default(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct BrokerConfig {
    pub bind: String,
    pub tcp: Option<u16>,
    pub tls_port: Option<u16>,
    pub ws: Option<u16>,
    pub wss: Option<u16>,
    pub path: String,
    pub origins: Vec<String>,
    pub username: String,
    pub password: String,
    pub allow_anonymous_lan: bool,
    pub tls: Tls,
    pub require_client_cert: bool,
}

impl Default for BrokerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1".into(),
            tcp: Some(1883),
            tls_port: None,
            ws: None,
            wss: None,
            path: "/mqtt".into(),
            origins: Vec::new(),
            username: String::new(),
            password: String::new(),
            allow_anonymous_lan: false,
            tls: Tls::default(),
            require_client_cert: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Starting,
    Running,
    Stopping,
    Failed,
}

#[derive(Clone, Default, Debug)]
pub struct Snapshot {
    pub generation: u64,
    pub state: State,
    pub detail: String,
    pub dropped: u64,
    pub clients: Vec<String>,
    pub subscriptions: Vec<String>,
    pub retained: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Rx,
    Tx,
    System,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub received: std::time::Instant,
    pub time: String,
    pub generation: u64,
    pub direction: Direction,
    pub detail: String,
    pub error: bool,
    pub message: Option<Publication>,
}

mod client;
mod session;
pub use client::Client;

fn field(value: &str, name: &str) -> Result<(), String> {
    if value.contains('\0') || value.len() > u16::MAX as usize {
        return Err(format!("Invalid {name} length or NUL"));
    }
    Ok(())
}

fn path(value: &str) -> Result<(), String> {
    if !value.starts_with('/')
        || value.len() > 1024
        || value
            .bytes()
            .any(|b| !b.is_ascii_graphic() || b"?#\\".contains(&b))
    {
        return Err("Use a WebSocket path like /mqtt with no query or fragment".into());
    }
    Ok(())
}

impl Tls {
    fn validate(&self) -> Result<(), String> {
        if self.cert.is_empty() != self.key.is_empty() {
            return Err("Provide both the certificate and private key".into());
        }
        for value in [&self.ca, &self.cert, &self.key] {
            field(value, "TLS file path")?;
        }
        Ok(())
    }
}

impl Publication {
    pub fn validate(&self) -> Result<(), String> {
        field(&self.topic, "topic")?;
        if self.topic.is_empty() || self.topic.contains(['+', '#']) {
            return Err("Publish to a nonempty topic without wildcards".into());
        }
        if self.qos > 2 {
            return Err("QoS must be 0, 1 or 2".into());
        }
        if self.payload.len() > MAX_PAYLOAD {
            return Err("Payload exceeds 1 MiB".into());
        }
        Ok(())
    }
}

mod broker;
pub use broker::Broker;
