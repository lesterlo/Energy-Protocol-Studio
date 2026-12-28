//! A standalone loopback BACnet meter for testing the desktop client.
mod device;
use bacnet::Link;
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    sync::atomic::AtomicBool,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    let fault = if args
        .last()
        .is_some_and(|a| matches!(a.as_str(), "timeout" | "no-rpm"))
    {
        args.pop().unwrap()
    } else {
        String::new()
    };
    let stop = AtomicBool::new(false);
    match args.first().map(String::as_str) {
        Some("ip") if args.len() <= 2 => {
            let port = args.get(1).map_or(Ok(47809), |p| p.parse::<u16>())?;
            let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
            let link = Link::udp(addr, addr)?;
            println!(
                "BACnet/IP listening on {} (device 1001)",
                link.local_address()?
            );
            device::serve(link, &fault, &stop)?;
        }
        #[cfg(unix)]
        Some("mstp") if args.len() == 1 => {
            use serialport::{SerialPort, TTYPort};
            let (master, slave) = TTYPort::pair()?;
            let link = Link::serial(Box::new(master), 38400, 1, 1, 1)?;
            // The extra slave handle keeps the master alive between clients.
            println!(
                "BACnet MS/TP on {} (38400 8N1, device 1001, MAC 1, client MAC 0, Max Master 1)",
                slave.name().unwrap()
            );
            device::serve_meter(link, &fault, &stop, Some(&slave))?;
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Usage: bacnet_sim (ip [port] | mstp) [timeout|no-rpm]",
            )
            .into());
        }
    }
    Ok(())
}
