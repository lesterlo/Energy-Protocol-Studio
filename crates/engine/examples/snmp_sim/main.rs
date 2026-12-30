//! Local synthetic device for trying read-only SNMP without hardware.
mod agent;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let agent = agent::spawn(1161).await?;
    println!(
        "SNMP simulator listening on {} (UDP)",
        agent.bound_addresses()[0].local_addr
    );
    agent.join().await?;
    Ok(())
}
