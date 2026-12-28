//! Optional loopback MCP endpoint and stdio relay for the running desktop app.
//! Discovery contains a per-run secret. Only nonce-bound proofs cross the socket.

mod tools;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use engine::Session;
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use rmcp::ServiceExt;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    runtime::Builder,
    sync::{Semaphore, oneshot},
    time::timeout,
};

const FILE_NAME: &str = "mcp.json";
const TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: [u8; 32],
}

fn random() -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("random source unavailable"))?;
    Ok(bytes)
}

fn proof(key: &hmac::Key, role: &[u8], challenge: &[u8; 64]) -> hmac::Tag {
    let mut context = hmac::Context::with_key(key);
    context.update(role);
    context.update(challenge);
    context.sign()
}

async fn authenticate(stream: &mut tokio::net::TcpStream, key: &hmac::Key) -> io::Result<()> {
    let mut challenge = [0; 64];
    stream.read_exact(&mut challenge[..32]).await?;
    challenge[32..].copy_from_slice(&random()?);
    stream.write_all(&challenge[32..]).await?;
    stream
        .write_all(proof(key, b"server", &challenge).as_ref())
        .await?;
    let mut response = [0; 32];
    stream.read_exact(&mut response).await?;
    hmac::verify(key, &[b"client".as_slice(), &challenge].concat(), &response)
        .map_err(|_| io::ErrorKind::PermissionDenied.into())
}

async fn listen(listener: tokio::net::TcpListener, session: Session, key: hmac::Key) {
    let slots = Arc::new(Semaphore::new(8));
    let tools = tools::Tools::new(session);
    loop {
        let Ok((mut socket, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let key = key.clone();
        let handler = tools.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Ok(Ok(())) = timeout(TIMEOUT, authenticate(&mut socket, &key)).await
                && let Ok(Ok(client)) =
                    timeout(Duration::from_secs(30), handler.serve(socket)).await
            {
                let _ = client.waiting().await;
            }
        });
    }
}

pub struct Server {
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
    discovery: PathBuf,
    _lock: File,
    session: Session,
}

impl Server {
    pub fn start(session: Session, dir: &Path) -> Result<Self, String> {
        Self::bind(session, dir).map_err(|error| format!("MCP startup failed ({error})"))
    }

    fn bind(session: Session, dir: &Path) -> io::Result<Self> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("mcp.lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("another desktop instance owns MCP"))?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let endpoint = Endpoint {
            port: listener.local_addr()?.port(),
            token: random()?,
        };
        let key = hmac::Key::new(hmac::HMAC_SHA256, &endpoint.token);
        let runtime = Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(8)
            .build()?;
        let listener = {
            let _entered = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        let discovery = dir.join(FILE_NAME);
        #[cfg(unix)]
        let mut temp = {
            let file = tempfile::NamedTempFile::new_in(dir)?;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
            file
        };
        #[cfg(windows)]
        let mut temp = windows::private_tempfile(dir)?;
        serde_json::to_writer(&mut temp, &endpoint)?;
        let (stop, stopped) = oneshot::channel();
        let shared = session.clone();
        let worker = thread::Builder::new()
            .name("mcp-server".into())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = stopped => {},
                        _ = listen(listener, shared, key) => {},
                    }
                });
                // Drop all sockets immediately, even if an engine operation is in flight.
                runtime.shutdown_background();
            })?;
        temp.persist(&discovery)?;
        session.log_mcp("MCP enabled on localhost");
        Ok(Self {
            stop: Some(stop),
            worker: Some(worker),
            discovery,
            _lock: lock,
            session,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.discovery);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.session.log_mcp("MCP disabled");
    }
}

fn connect(dir: &Path) -> io::Result<TcpStream> {
    #[cfg(unix)]
    let file = {
        let file = File::open(dir.join(FILE_NAME))?;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other("discovery file is not private"));
        }
        file
    };
    #[cfg(windows)]
    let file = windows::open_private(&dir.join(FILE_NAME))?;
    let endpoint: Endpoint = serde_json::from_reader(file.take(1024))
        .map_err(|_| io::Error::other("invalid discovery file"))?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &endpoint.token);
    let mut stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, endpoint.port).into(), TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut challenge = [0; 64];
    challenge[..32].copy_from_slice(&random()?);
    stream.write_all(&challenge[..32])?;
    stream.read_exact(&mut challenge[32..])?;
    let mut response = [0; 32];
    stream.read_exact(&mut response)?;
    hmac::verify(
        &key,
        &[b"server".as_slice(), &challenge].concat(),
        &response,
    )
    .map_err(|_| io::Error::other("server authentication failed"))?;
    stream.write_all(proof(&key, b"client", &challenge).as_ref())?;
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok(stream)
}

// Forward each available fragment promptly. On Linux, io::copy can use
// splice(2) between pipes and TCP and delay a partial frame indefinitely.
fn forward(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                to.write_all(&buffer[..n])?;
                to.flush()?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Relay a single stdio client. The CLI exits when the server closes the socket,
/// even if the client still holds stdin open.
pub fn bridge(dir: &Path) -> Result<(), String> {
    let mut stream =
        connect(dir).map_err(|e| format!("Enable MCP in Energy Protocol Tester ({e})"))?;
    let mut upstream = stream.try_clone().map_err(|e| e.to_string())?;
    thread::spawn(move || {
        let _ = forward(io::stdin().lock(), &mut upstream);
        let _ = upstream.shutdown(Shutdown::Write);
    });
    forward(&mut stream, io::stdout().lock()).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader};

    fn call(client: &mut BufReader<TcpStream>, request: Value) -> Value {
        writeln!(client.get_mut(), "{request}").unwrap();
        let mut line = String::new();
        client.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn authenticates_advertises_tools_and_closes_open_clients() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let session = Session::open(root.to_owned()).unwrap();
        assert!(connect(root).is_err());
        let server = Server::start(session.clone(), root).unwrap();
        assert!(Server::start(session.clone(), root).is_err());
        let file = root.join(FILE_NAME);
        #[cfg(unix)]
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        #[cfg(windows)]
        windows::open_private(&file).unwrap();
        let first: Endpoint = serde_json::from_reader(File::open(&file).unwrap()).unwrap();
        let mut bad = TcpStream::connect((Ipv4Addr::LOCALHOST, first.port)).unwrap();
        bad.set_read_timeout(Some(TIMEOUT)).unwrap();
        bad.write_all(&[0; 64]).unwrap();
        bad.read_exact(&mut [0; 64]).unwrap();
        assert_eq!(bad.read(&mut [0; 1]).unwrap(), 0);

        let socket = connect(root).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut client = BufReader::new(socket);
        let init = call(
            &mut client,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        );
        assert!(
            init["result"]["capabilities"]["tools"].is_object(),
            "{init}"
        );
        writeln!(
            client.get_mut(),
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        let result = call(
            &mut client,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        );
        let mut names = result["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            [
                "connect",
                "disconnect",
                "get_activity_log",
                "get_samples",
                "get_status",
                "goose_get_dataset",
                "goose_get_events",
                "goose_get_statistics",
                "goose_get_status",
                "goose_get_stream",
                "goose_list_streams",
                "goose_simulator_status",
                "iec61850_browse",
                "iec61850_read",
                "list_profiles",
                "reports_get_block",
                "reports_get_events",
                "reports_get_status",
                "reports_list_blocks",
                "scl_get_access_point",
                "scl_get_catalog",
                "scl_get_dataset",
                "watch_add",
                "watch_list",
                "watch_remove",
                "watch_start",
                "watch_stop"
            ]
        );
        for tool in result["result"]["tools"].as_array().unwrap() {
            if ["goose_", "reports_", "scl_"]
                .iter()
                .any(|prefix| tool["name"].as_str().unwrap().starts_with(prefix))
            {
                assert_eq!(tool["annotations"]["readOnlyHint"], true);
            }
        }
        let status = call(
            &mut client,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_status","arguments":{}}}),
        );
        assert_eq!(status["result"]["structuredContent"]["connected"], false);
        let invalid = call(
            &mut client,
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"connect","arguments":{"host":"localhost","id":"unknown"}}}),
        );
        assert!(invalid["error"].is_object() || invalid["result"]["isError"] == true);
        drop(server);
        assert!(!file.exists());
        assert_eq!(client.read(&mut [0; 1]).unwrap(), 0);
        let _server = Server::start(session, root).unwrap();
        let second: Endpoint = serde_json::from_reader(File::open(&file).unwrap()).unwrap();
        assert!(first.token != second.token);
    }
}
