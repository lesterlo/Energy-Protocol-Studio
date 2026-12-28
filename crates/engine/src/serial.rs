pub(crate) fn builder(path: &str, baud: u32) -> serialport::SerialPortBuilder {
    serialport::new(path, driver_baud(path, baud, cfg!(target_os = "macos")))
}

fn driver_baud(path: &str, baud: u32, macos: bool) -> u32 {
    // macOS pseudo-terminals reject IOSSIOSPEED. Zero tells serialport to
    // skip that ioctl. Both protocols still time frames at the chosen baud.
    if macos
        && let Some(id) = path.strip_prefix("/dev/ttys")
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
    {
        0
    } else {
        baud
    }
}

#[cfg(test)]
mod tests {
    use super::driver_baud;

    #[test]
    fn only_macos_pty_slaves_skip_the_baud_ioctl() {
        for path in ["/dev/ttys000", "/dev/ttys1", "/dev/ttys1234"] {
            assert_eq!(driver_baud(path, 38400, true), 0, "{path}");
            assert_eq!(driver_baud(path, 38400, false), 38400, "{path}");
        }
        for path in [
            "/dev/ttys",
            "/dev/ttys0a",
            "/dev/ttys000/1",
            "/dev/tty.usbserial-123",
            "/dev/cu.usbserial-123",
            "/dev/ttyS0",
            "/dev/ttyUSB0",
            "/dev/pts/0",
        ] {
            assert_eq!(driver_baud(path, 9600, true), 9600, "{path}");
            assert_eq!(driver_baud(path, 9600, false), 9600, "{path}");
        }
    }
}
