//! Write the deterministic local demo scenario without any networking.
fn main() -> Result<(), String> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("Usage: profinet_lab <output.pcap>")?;
    engine::profinet::write_lab_pcap(std::path::Path::new(&path))
}
