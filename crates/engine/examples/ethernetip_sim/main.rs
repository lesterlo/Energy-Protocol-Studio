//! Standalone loopback fixture. No production identity or fieldbus access.
mod device;

use device::Mode;
use std::{
    io,
    net::{Ipv4Addr, TcpListener, UdpSocket},
    thread,
};

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let port = args
        .next()
        .unwrap_or_else(|| "44819".into())
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| io::Error::other("Specify a port in 1–65535"))?;
    let mode = match (args.next().as_deref(), args.next()) {
        (None | Some("normal"), None) => Mode::Normal,
        (Some("timeout"), None) => Mode::Timeout,
        (Some("unsupported"), None) => Mode::Unsupported,
        (Some("malformed"), None) => Mode::Malformed,
        (Some("invalid-quality"), None) => Mode::InvalidQuality,
        (Some("disconnect"), None) => Mode::Disconnect,
        _ => {
            return Err(io::Error::other(
                "Expected [port] [normal|timeout|unsupported|malformed|invalid-quality|disconnect]",
            ));
        }
    };
    let addr = (Ipv4Addr::LOCALHOST, port);
    let tcp = TcpListener::bind(addr)?;
    let udp = UdpSocket::bind(addr)?;
    println!("EPT Loopback UDP/TCP 127.0.0.1:{port} · Assembly 100 attribute 3 · {mode:?}");
    thread::spawn(move || {
        loop {
            if let Err(e) = device::announce(&udp) {
                eprintln!("UDP discovery stopped: {e}");
                break;
            }
        }
    });
    for stream in tcp.incoming() {
        if let Err(e) = device::serve(stream?, mode) {
            eprintln!("Session closed: {e}");
        }
    }
    Ok(())
}
