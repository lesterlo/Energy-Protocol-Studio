//! Synthetic MQTT meter for the desktop lab. No commands operate real equipment.
use engine::mqtt::{Client, ClientConfig, Direction, Publication, State, Transport, Version};
use std::{
    collections::VecDeque,
    env, process, thread,
    time::{Duration, Instant},
};

const USAGE: &str = "mqtt_meter [--host HOST] [--port PORT] [--transport tcp|tls|ws|wss]
  [--path /mqtt] [--v5] [--ca FILE] [--cert FILE --key FILE] [--username USER]
  [--interval SECONDS] [--topic ADDITIONAL_TOPIC] [--fault binary|malformed|loss]
Supply any password through MQTT_PASSWORD. Defaults to TCP 127.0.0.1:1883 every second.
Restart manually after loss. The extra topic emits /status once at start (non-retained)
and sends its first reading after one interval.";

const BASE: &str = "energy/meter01";
const TELEMETRY: &[u8] = br#"{"voltage":230,"current":12.5,"power":2875,"frequency":50}"#;

#[derive(PartialEq, Default)]
enum Fault {
    #[default]
    None,
    Binary,
    Malformed,
    Loss,
}

struct Meter {
    topic: Option<String>,
    interval: Duration,
    fault: Fault,
}

fn message(topic: String, payload: &[u8], retain: bool) -> Publication {
    Publication {
        topic,
        payload: payload.to_vec(),
        qos: 1,
        retain,
    }
}

impl Meter {
    fn availability(&self) -> VecDeque<Publication> {
        let mut messages = VecDeque::from([message(format!("{BASE}/status"), b"online", true)]);
        if let Some(topic) = &self.topic {
            messages.push_back(message(format!("{topic}/status"), b"online", false));
        }
        messages
    }

    fn sample(&self, queue: &mut VecDeque<Publication>, initial: bool) {
        for (name, value) in [
            ("voltage", "230"),
            ("current", "12.5"),
            ("power", "2875"),
            ("frequency", "50"),
        ] {
            queue.push_back(message(format!("{BASE}/{name}"), value.as_bytes(), false));
        }
        let telemetry = if self.fault == Fault::Malformed {
            b"{\"voltage\":"
        } else {
            TELEMETRY
        };
        queue.push_back(message(format!("{BASE}/telemetry"), telemetry, false));
        if !initial && let Some(topic) = &self.topic {
            queue.push_back(message(topic.clone(), telemetry, false));
        }
        if self.fault == Fault::Binary {
            queue.push_back(message(format!("{BASE}/binary"), &[0, 255, 128, 42], false));
        }
    }

    fn run(&self, config: ClientConfig) -> Result<(), String> {
        let mut client = Client::default();
        client.start(config)?;
        while client.snapshot().state == State::Starting {
            thread::sleep(Duration::from_millis(10));
        }
        let session = client.snapshot();
        if session.state != State::Running {
            return Err(session.detail);
        }
        let command = format!("{BASE}/command");
        client.subscribe(command.clone(), 1)?;
        println!("Connected. Send read to {command} for a synthetic response.");
        let mut pending = self.availability();
        self.sample(&mut pending, true);
        let mut sampled = Instant::now();
        // Allow one outstanding SUBACK or PUBACK. Bound queued responses even
        // when a peer sends commands more quickly than the broker can ack them.
        let mut busy = true;
        loop {
            let state = client.snapshot();
            if state.state != State::Running || state.dropped != 0 {
                return Err(format!(
                    "{} ({} events dropped)",
                    state.detail, state.dropped
                ));
            }
            for event in client.drain() {
                if event.error {
                    return Err(event.detail);
                }
                if event.direction == Direction::Tx {
                    busy = false;
                } else if event.direction == Direction::Rx
                    && let Some(m) = event.message
                    && m.topic == command
                    && m.payload == b"read"
                    && !m.retain
                    && pending.len() < 32
                {
                    pending.push_back(message(format!("{BASE}/response"), TELEMETRY, false));
                }
            }
            if !busy {
                if pending.is_empty() && self.fault == Fault::Loss {
                    // Skip DISCONNECT and the Client destructor to trigger the broker's Last Will.
                    println!("Simulating link loss");
                    process::exit(0);
                }
                if sampled.elapsed() >= self.interval
                    && self.fault != Fault::Loss
                    && pending.len() < 32
                {
                    self.sample(&mut pending, false);
                    sampled = Instant::now();
                }
                if let Some(m) = pending.pop_front() {
                    client.publish(session.generation, m)?;
                    busy = true;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn main() -> Result<(), String> {
    let mut config = ClientConfig {
        will: Some(message(format!("{BASE}/status"), b"offline", true)),
        ..Default::default()
    };
    let mut meter = Meter {
        topic: None,
        interval: Duration::from_secs(1),
        fault: Fault::None,
    };
    let mut port = None;
    let mut args = env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("Missing value for {flag}"))
        };
        match flag.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--host" => config.host = value()?,
            "--port" => port = Some(value()?.parse().map_err(|_| "Invalid port")?),
            "--path" => config.path = value()?,
            "--v5" => config.version = Version::V5,
            "--transport" => {
                config.transport = match value()?.as_str() {
                    "tcp" => Transport::Tcp,
                    "tls" => Transport::Tls,
                    "ws" => Transport::Ws,
                    "wss" => Transport::Wss,
                    _ => return Err(USAGE.into()),
                }
            }
            "--ca" => config.tls.ca = value()?,
            "--cert" => config.tls.cert = value()?,
            "--key" => config.tls.key = value()?,
            "--username" => config.username = value()?,
            "--topic" => {
                let topic = value()?;
                message(topic.clone(), TELEMETRY, false).validate()?;
                message(format!("{topic}/status"), b"online", false).validate()?;
                meter.topic = Some(topic);
            }
            "--interval" => {
                let seconds = value()?
                    .parse::<std::num::NonZeroU64>()
                    .map_err(|_| "Use positive whole seconds")?;
                meter.interval = Duration::from_secs(seconds.get());
            }
            "--fault" => {
                meter.fault = match value()?.as_str() {
                    "binary" => Fault::Binary,
                    "malformed" => Fault::Malformed,
                    "loss" => Fault::Loss,
                    _ => return Err(USAGE.into()),
                }
            }
            _ => return Err(USAGE.into()),
        }
    }
    config.port = port.unwrap_or_else(|| config.transport.default_port());
    if !config.username.is_empty() {
        config.password = env::var("MQTT_PASSWORD").unwrap_or_default();
        if !config.transport.secure() {
            eprintln!("Warning: MQTT credentials travel in clear text without TLS.");
        }
    }
    meter.run(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_precedes_gateway_samples() {
        let meter = Meter {
            topic: Some("demo/gateway".into()),
            interval: Duration::from_secs(60),
            fault: Fault::None,
        };
        let mut messages = meter.availability();
        meter.sample(&mut messages, true);
        assert_eq!(
            messages[0],
            message(format!("{BASE}/status"), b"online", true)
        );
        assert_eq!(
            messages[1],
            message("demo/gateway/status".into(), b"online", false)
        );
        assert!(messages.iter().all(|m| m.topic != "demo/gateway"));
        messages.clear();
        meter.sample(&mut messages, false);
        assert_eq!(
            messages.back(),
            Some(&message("demo/gateway".into(), TELEMETRY, false))
        );
        let json: serde_json::Value = serde_json::from_slice(TELEMETRY).unwrap();
        for m in messages.iter().take(4) {
            let name = m.topic.rsplit('/').next().unwrap();
            assert_eq!(json[name].to_string().as_bytes(), m.payload);
        }
    }

    #[test]
    fn inject_only_the_selected_payload_fault() {
        let mut meter = Meter {
            topic: None,
            interval: Duration::from_secs(1),
            fault: Fault::Binary,
        };
        let mut messages = VecDeque::new();
        meter.sample(&mut messages, true);
        assert!(std::str::from_utf8(&messages.pop_back().unwrap().payload).is_err());
        assert_eq!(messages.back().unwrap().payload, TELEMETRY);
        messages.clear();
        meter.fault = Fault::Malformed;
        meter.sample(&mut messages, true);
        assert_eq!(messages.len(), 5);
        assert!(
            serde_json::from_slice::<serde_json::Value>(&messages.back().unwrap().payload).is_err()
        );
    }
}
