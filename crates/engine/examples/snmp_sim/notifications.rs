//! Opt-in loopback notification sequence using the synthetic meter's USM engine.
use async_snmp::{
    Auth, AuthProtocol, Client, PrivProtocol, Retry, RunningAgent, UsmConfig, Value, VarBind, oid,
};
use engine::snmp::Version;
use std::{error::Error, time::Duration};
use time::OffsetDateTime;
use uuid::Uuid;

struct Condition {
    id: String,
    resource: &'static str,
    code: i32,
    severity: i32,
    threshold: i32,
}

impl Condition {
    fn snapshot(
        &self,
        sequence: u32,
        cleared: bool,
        reading: i32,
        message: &'static str,
    ) -> Vec<VarBind> {
        let now = OffsetDateTime::now_utc();
        let [hi, lo] = (now.year() as u16).to_be_bytes();
        let timestamp = vec![
            hi,
            lo,
            now.month() as u8,
            now.day(),
            now.hour(),
            now.minute(),
            now.second(),
            (now.millisecond() / 100) as u8,
            b'+',
            0,
            0,
        ];
        let prefix = oid!(1, 3, 6, 1, 4, 1, 32473, 1, 3);
        [
            Value::Integer(self.code),
            Value::OctetString(self.id.clone().into()),
            Value::OctetString(self.resource.into()),
            Value::Integer(self.severity),
            Value::Integer(if cleared { 2 } else { 1 }),
            Value::Gauge32(sequence),
            Value::OctetString(timestamp.into()),
            Value::OctetString(message.into()),
            Value::Integer(reading),
            Value::Integer(self.threshold),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, value)| VarBind::new(prefix.child(index as u32 + 1).child(0), value))
        .collect()
    }
}

pub async fn run(
    agent: &RunningAgent,
    version: Version,
    port: u16,
    pause: Duration,
) -> Result<(), Box<dyn Error>> {
    let auth = match version {
        Version::V2c => Auth::v2c("public"),
        Version::V3 => UsmConfig::new("reader")
            .auth_priv(
                AuthProtocol::Sha256,
                b"example-auth",
                PrivProtocol::Aes128,
                b"example-priv",
            )?
            .into(),
    };
    let mut builder = Client::builder(format!("127.0.0.1:{port}"), auth)
        .request_timeout(Duration::from_secs(1))
        .retry(Retry::fixed(2, Duration::from_millis(250))?);
    if version == Version::V3 {
        builder = builder
            .local_engine(agent.local_engine())
            .notification_context_name("lab");
    }
    let client = builder.connect().await?;
    let voltage = Condition {
        id: Uuid::new_v4().to_string(),
        resource: "input-A",
        code: 1001,
        severity: 1,
        threshold: 2500,
    };
    let current = Condition {
        id: Uuid::new_v4().to_string(),
        resource: "input-B",
        code: 1002,
        severity: 4,
        threshold: 1000,
    };
    let alarm = oid!(1, 3, 6, 1, 4, 1, 32473, 1, 0, 1);
    let unknown = oid!(1, 3, 6, 1, 4, 1, 32473, 1, 0, 99);
    let mut first = vec![];
    let mut update = vec![];
    for step in 1..=8 {
        tokio::time::sleep(pause).await;
        let (name, inform, oid, fields) = match step {
            1 => {
                first = voltage.snapshot(1, false, 2535, "High voltage on input A");
                ("Raise critical voltage", true, &alarm, first.clone())
            }
            2 => (
                "Raise current warning",
                false,
                &alarm,
                current.snapshot(1, false, 1040, "High current on input B"),
            ),
            3 => {
                update = voltage.snapshot(2, false, 2580, "Voltage still rising on input A");
                ("Update voltage", true, &alarm, update.clone())
            }
            // Preserve the original timestamps as well as sequence numbers.
            4 => ("Duplicate update", true, &alarm, update.clone()),
            5 => ("Late first revision", true, &alarm, first.clone()),
            6 => ("Unknown notification", false, &unknown, vec![]),
            7 => (
                "Clear voltage",
                true,
                &alarm,
                voltage.snapshot(3, true, 2470, "Voltage normal on input A"),
            ),
            _ => (
                "Clear current",
                true,
                &alarm,
                current.snapshot(2, true, 955, "Current normal on input B"),
            ),
        };
        let ticks = agent.uptime_hundredths();
        if inform {
            client
                .send_inform(oid, ticks, fields)
                .await
                .map_err(|_| "Inform failed. Check listener address and security settings.")?;
            println!("{step}/8  {name}  (Inform response received)");
        } else {
            client
                .send_trap(oid, ticks, fields)
                .await
                .map_err(|_| "Trap send failed")?;
            println!("{step}/8  {name}  (Trap sent locally)");
        }
    }
    Ok(())
}
