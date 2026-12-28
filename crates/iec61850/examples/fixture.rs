use std::{thread, time::Duration};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "18102".into())
        .parse()?;
    let mut server = iec61850::Fixture::start(port)?;
    println!("READY 127.0.0.1:{port}");
    let mut seen = 0;
    for tick in (0..40).cycle() {
        thread::sleep(Duration::from_millis(500));
        server.update(12.25 + tick as f32 * 0.125);
        let access = server.access();
        for entry in &access[seen..] {
            if entry.starts_with("write ") {
                eprintln!("{entry}");
            }
        }
        if seen < 10_000 && access.len() == 10_000 {
            eprintln!("Fixture access log full. Restart the fixture to record more writes.");
        }
        seen = access.len();
    }
    Ok(())
}
