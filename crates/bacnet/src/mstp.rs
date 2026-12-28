use crate::{
    Address, Link, Traffic,
    bridge::ffi,
    link::{Transport, record},
};
use serialport::SerialPort;
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    time::{Duration, Instant},
};

pub(crate) struct Serial {
    pub mac: u8,
    port: Box<dyn SerialPort>,
    bus: cxx::UniquePtr<ffi::Bus>,
    start: Instant,
    input: [u8; 1024],
    buffered: usize,
}

pub fn validate_mstp(baud: u32, mac: u8, max_master: u8, max_info: u8) -> io::Result<()> {
    if !matches!(baud, 9600 | 19200 | 38400 | 57600 | 76800 | 115200)
        || max_master == 0
        || max_master > 127
        || mac > max_master
        || max_info == 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid MS/TP baud rate, MAC, Max Master or Max Info Frames",
        ));
    }
    Ok(())
}

impl Link {
    /// Use a preconfigured 8N1 port, including a virtual serial peer.
    pub fn serial(
        mut port: Box<dyn SerialPort>,
        baud: u32,
        mac: u8,
        max_master: u8,
        max_info: u8,
    ) -> io::Result<Self> {
        validate_mstp(baud, mac, max_master, max_info)?;
        port.set_timeout(Duration::from_millis(1))?;
        let serial = Serial {
            port,
            bus: ffi::make_bus(baud, mac, max_master, max_info),
            mac,
            start: Instant::now(),
            input: [0; 1024],
            buffered: 0,
        };
        Ok(Self {
            transport: Transport::Mstp(Box::new(serial)),
            history: VecDeque::new(),
        })
    }

    pub(crate) fn cancel_pending(&mut self) {
        if let Transport::Mstp(link) = &mut self.transport {
            link.bus.pin_mut().cancel();
        }
    }
}

impl Serial {
    pub fn queue(&mut self, to: Address, packet: &[u8]) -> io::Result<()> {
        let dest = match to {
            Address::Mstp(mac) if mac != self.mac && mac < 255 => mac,
            Address::Broadcast => 255,
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        if !self.bus.pin_mut().queue(dest, packet) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }

    pub fn poll(
        &mut self,
        history: &mut VecDeque<Traffic>,
    ) -> io::Result<Option<(Address, Vec<u8>, bool)>> {
        if self.buffered == 0 {
            match self.port.read(&mut self.input) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.buffered = n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        let step = self.bus.pin_mut().step(
            self.start.elapsed().as_micros() as u64,
            &self.input[..self.buffered],
        );
        self.input.copy_within(step.consumed..self.buffered, 0);
        self.buffered -= step.consumed;
        if !step.tx.is_empty() {
            self.port.write_all(&step.tx)?;
            record(history, true, Address::Mstp(step.tx[3]), &step.tx);
        } else if self.buffered != 0 && step.consumed == 0 {
            // The token machine is waiting for a silent turnaround interval.
            std::thread::sleep(Duration::from_micros(250));
        }
        if step.received {
            let src = Address::Mstp(step.rx[4]);
            record(history, false, src, &step.rx);
            return Ok(Some((
                src,
                step.rx[8..step.rx.len() - 2].to_vec(),
                step.rx[3] == 255,
            )));
        }
        Ok(None)
    }
}
