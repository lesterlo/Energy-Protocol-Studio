use super::{Config, Exchange, Parity, Request, Transport, codec::crc};
use serialport::{ClearBuffer, SerialPort, StopBits};
use std::{
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const SLICE: Duration = Duration::from_millis(25);

pub(super) enum Link {
    Tcp(TcpStream),
    Rtu {
        port: Box<dyn SerialPort>,
        gap: Duration,
        last_rx: Instant,
    },
}

fn remaining(deadline: Instant, cancel: &AtomicBool) -> Result<Duration, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| "Modbus operation timed out".into())
}

impl Link {
    pub(super) fn open(
        config: &Config,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let link = match &config.transport {
            Transport::Tcp { host, port } => {
                let addresses = (host.trim(), *port)
                    .to_socket_addrs()
                    .map_err(|e| e.to_string())?;
                let mut error = "No address for TCP host".to_string();
                let mut connection = None;
                for addr in addresses {
                    match TcpStream::connect_timeout(&addr, remaining(deadline, cancel)?) {
                        Ok(socket) => {
                            connection = Some(socket);
                            break;
                        }
                        Err(err) => error = err.to_string(),
                    }
                }
                Self::Tcp(connection.ok_or(error)?)
            }
            Transport::Rtu {
                path,
                baud,
                parity,
                stop_bits,
                ..
            } => {
                let port = crate::serial::builder(path, *baud)
                    .parity(match parity {
                        Parity::None => serialport::Parity::None,
                        Parity::Odd => serialport::Parity::Odd,
                        Parity::Even => serialport::Parity::Even,
                    })
                    .stop_bits(if *stop_bits == 2 {
                        StopBits::Two
                    } else {
                        StopBits::One
                    })
                    .timeout(SLICE)
                    .open()
                    .map_err(|e| e.to_string())?;
                // Modbus serial line t3.5, using actual configured character width.
                let bits = 9 + u64::from(*stop_bits) + u64::from(*parity != Parity::None);
                let gap = if *baud > 19200 {
                    Duration::from_micros(1750)
                } else {
                    Duration::from_micros((bits * 3_500_000).div_ceil((*baud).into()))
                };
                Self::Rtu {
                    port,
                    gap,
                    last_rx: Instant::now(),
                }
            }
        };
        remaining(deadline, cancel)?;
        Ok(link)
    }

    pub(super) fn exchange(
        &mut self,
        config: &Config,
        request: Request,
        frame: Vec<u8>,
        cancel: &AtomicBool,
    ) -> Exchange {
        let start = Instant::now();
        let deadline = start + Duration::from_millis(config.timeout_ms.into());
        let mut sent = 0;
        let mut rx = Vec::new();
        let mut valid_exception = false;
        let result = (|| {
            if let Self::Rtu { port, gap, last_rx } = self {
                while let Some(wait) = gap.checked_sub(last_rx.elapsed()) {
                    std::thread::sleep(wait.min(SLICE).min(remaining(deadline, cancel)?));
                }
                port.clear(ClearBuffer::Input).map_err(|e| e.to_string())?;
            }
            // Resume short writes only at the first unsent byte. Never resend a request.
            while sent < frame.len() {
                let timeout = remaining(deadline, cancel)?.min(SLICE);
                let bytes = &frame[sent..];
                let result = match self {
                    Self::Tcp(socket) => {
                        socket
                            .set_write_timeout(Some(timeout))
                            .map_err(|e| e.to_string())?;
                        socket.write(bytes)
                    }
                    Self::Rtu { port, .. } => {
                        port.set_timeout(timeout).map_err(|e| e.to_string())?;
                        port.write(bytes)
                    }
                };
                sent += progress(result)?;
            }
            let pdu = match self {
                Self::Tcp(socket) => {
                    while rx.len() < 6 {
                        let size = 6 - rx.len();
                        receive_tcp(socket, &mut rx, size, remaining(deadline, cancel)?)?;
                    }
                    let len = u16::from_be_bytes([rx[4], rx[5]]) as usize;
                    if !(2..=254).contains(&len) {
                        return Err("Invalid MBAP length".into());
                    }
                    while rx.len() < 6 + len {
                        let size = 6 + len - rx.len();
                        receive_tcp(socket, &mut rx, size, remaining(deadline, cancel)?)?;
                    }
                    if rx[..2] != frame[..2] {
                        return Err("TCP transaction ID mismatch".into());
                    }
                    if rx[2..4] != [0, 0] {
                        return Err("Invalid Modbus protocol ID".into());
                    }
                    if rx[6] != config.unit {
                        return Err("TCP unit ID mismatch".into());
                    }
                    &rx[7..]
                }
                Self::Rtu { port, gap, last_rx } => {
                    receive_rtu(port.as_mut(), &request, &mut rx, *gap, deadline, cancel)?;
                    *last_rx = Instant::now();
                    let end = rx.len() - 2;
                    if rx[end..] != crc(&rx[..end]) {
                        return Err("RTU CRC mismatch".into());
                    }
                    if rx[0] != config.unit {
                        return Err("RTU unit ID mismatch".into());
                    }
                    &rx[1..end]
                }
            };
            valid_exception = pdu.len() == 2 && pdu[0] == (request.function() | 0x80);
            request.decode(pdu)
        })();
        // On ambiguous failure discard the connection so a late reply cannot
        // satisfy the next request. A well-framed exception is synchronized.
        let close = result.is_err() && !valid_exception;
        Exchange {
            indices: vec![],
            tcp: matches!(self, Self::Tcp(_)),
            close,
            request,
            tx: frame[..sent].to_vec(),
            rx,
            elapsed: start.elapsed(),
            result,
        }
    }
}

fn progress(result: io::Result<usize>) -> Result<usize, String> {
    match result {
        Ok(0) => Err("Connection closed during Modbus exchange".into()),
        Ok(n) => Ok(n),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(0)
        }
        Err(err) => Err(err.to_string()),
    }
}

fn receive_tcp(
    socket: &mut TcpStream,
    rx: &mut Vec<u8>,
    size: usize,
    remaining: Duration,
) -> Result<(), String> {
    socket
        .set_read_timeout(Some(remaining.min(SLICE)))
        .map_err(|e| e.to_string())?;
    let mut bytes = [0; 254];
    let n = progress(socket.read(&mut bytes[..size]))?;
    rx.extend(&bytes[..n]);
    Ok(())
}

fn receive_rtu(
    port: &mut dyn SerialPort,
    request: &Request,
    rx: &mut Vec<u8>,
    gap: Duration,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut last_byte = Instant::now();
    loop {
        let mut timeout = remaining(deadline, cancel)?.min(SLICE);
        // For opaque functions a caller-supplied size tolerates arbitrary
        // fragmentation. Otherwise end an opaque response at bus silence.
        let expected = if rx.get(1).is_some_and(|fc| fc & 0x80 != 0) {
            Some(5)
        } else {
            match request {
                Request::Read { .. } => rx.get(2).map(|&count| 5 + count as usize),
                Request::Write { .. } => Some(8),
                Request::Raw { expected_len, .. } => *expected_len,
            }
        };
        if let Some(n) = expected {
            if n > 256 || rx.len() > n {
                return Err("Invalid RTU response length".into());
            }
            if rx.len() == n {
                return Ok(());
            }
        } else if !rx.is_empty() && matches!(request, Request::Raw { .. }) {
            if last_byte.elapsed() >= gap {
                return if rx.len() >= 4 {
                    Ok(())
                } else {
                    Err("Truncated RTU frame".into())
                };
            }
            timeout = timeout.min(gap.saturating_sub(last_byte.elapsed()));
        }
        port.set_timeout(timeout).map_err(|e| e.to_string())?;
        let mut bytes = [0; 257];
        let n = progress(port.read(&mut bytes))?;
        if n > 0 {
            last_byte = Instant::now();
            rx.extend(&bytes[..n]);
            if rx.len() > 256 {
                return Err("Oversized RTU response".into());
            }
        }
    }
}
