//! Local-only Modbus equipment simulator for manual desktop testing.
mod device;
use device::Device;
use std::{
    io,
    net::{Ipv4Addr, TcpListener},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut device = Device::new();
    match args.first().map(String::as_str) {
        Some("tcp") if args.len() <= 2 => {
            let port = args.get(1).map_or(Ok(1502), |p| p.parse::<u16>())?;
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
            println!(
                "Modbus TCP listening on {} (unit 1)",
                listener.local_addr()?
            );
            for connection in listener.incoming() {
                if let Err(e) = device.tcp(&mut connection?) {
                    eprintln!("Client disconnected: {e}");
                }
            }
            Ok(())
        }
        #[cfg(unix)]
        Some("rtu") if args.len() == 1 => {
            let mut bus = device::rtu::Bus::new()?;
            println!("Modbus RTU on {} (9600 8N1, unit 1)", bus.path());
            loop {
                bus.step(&mut device)?;
            }
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Usage: modbus_sim tcp [port] | rtu",
        )
        .into()),
    }
}
