use directories::ProjectDirs;
use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("{error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn config_dir() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("EPT_CONFIG_DIR") {
        let dir = PathBuf::from(path);
        if !dir.is_absolute() {
            return Err("EPT_CONFIG_DIR must be an absolute path".into());
        }
        return Ok(dir);
    }
    let dirs = ProjectDirs::from("org", "EnergyProtocolTester", "EnergyProtocolTester")
        .ok_or("Could not find the user's configuration directory")?;
    // Profiles, locks and MCP discovery belong to one machine, even for
    // Windows accounts with roaming application data.
    Ok(dirs.config_local_dir().to_owned())
}

#[cfg(windows)]
fn detach_private_console() {
    use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
    // Explorer allocates an otherwise empty console for a console-subsystem
    // binary. Keep shared terminals and all CLI standard handles intact.
    let mut process = 0;
    // SAFETY: the buffer has room for exactly one process ID.
    unsafe {
        if GetConsoleProcessList(&mut process, 1) == 1 {
            FreeConsole();
        }
    }
}

fn run() -> Result<(), String> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let mcp = match args.as_slice() {
        [cmd] if cmd == "--version" => {
            println!("{}", ui_egui::BUILD_VERSION);
            return Ok(());
        }
        [cmd] if cmd == "mcp" => true,
        [] => false,
        _ => return Err("Usage: energy-protocol-tester [mcp | --version]".to_owned()),
    };
    let config_dir = config_dir()?;
    if mcp {
        return mcp::bridge(&config_dir);
    }
    let session = engine::Session::open(config_dir.clone())?;
    #[cfg(windows)]
    detach_private_console();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1360., 850.])
            .with_min_inner_size([960., 620.]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "Energy Protocol Tester",
        options,
        Box::new(move |cc| Ok(Box::new(ui_egui::Workbench::new(cc, session, config_dir)))),
    )
    .map_err(|error| error.to_string())
}
