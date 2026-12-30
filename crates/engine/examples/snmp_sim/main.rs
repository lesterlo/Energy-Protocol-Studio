//! Local synthetic device for trying read-only SNMP without hardware.
mod agent;
mod notifications;

use engine::snmp::Version;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let alarms = match (args.next().as_deref(), args.next().as_deref(), args.next()) {
        (None, None, None) => None,
        (Some("--alarms"), Some("v2c"), None) => Some(Version::V2c),
        (Some("--alarms"), Some("v3"), None) => Some(Version::V3),
        _ => return Err("Usage: snmp_sim [--alarms v2c|v3]".into()),
    };
    let agent = agent::spawn(1161).await?;
    println!(
        "SNMP simulator listening on {} (UDP)",
        agent.bound_addresses()[0].local_addr
    );
    if let Some(version) = alarms {
        println!("Starting {version:?} notifications to 127.0.0.1:1162 every 4 seconds");
        notifications::run(&agent, version, 1162, Duration::from_secs(4)).await?;
        println!("Alarm sequence complete. Meter reads remain available until Ctrl+C.");
    }
    agent.join().await?;
    Ok(())
}
