//! Exercise the installed CLI interface, including desktop discovery and an
//! actual MMS association. Only the child receives a config override.
use engine::{Command, Profile, Session};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    process::{Child, Command as Process, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

struct Client {
    child: Child,
    lines: Receiver<String>,
    id: u32,
}

impl Client {
    fn send(&mut self, message: Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0", "id":self.id, "method":method, "params":params}));
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|err| panic!("request {method} {} failed {err}", self.id));
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], self.id, "{reply}");
        reply
    }

    fn rejected(&mut self, name: &str, arguments: Value) {
        let reply = self.rpc("tools/call", json!({"name":name,"arguments":arguments}));
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{reply}"
        );
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let reply = self.rpc(method, params);
        assert!(reply["error"].is_null(), "{reply}");
        reply["result"].clone()
    }

    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.request("tools/call", json!({"name":name,"arguments":arguments}));
        assert_eq!(result["isError"], false, "{result}");
        result["structuredContent"].clone()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn stdio_relay_controls_the_desktop_session() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("Energy Protocol Studio Δ");
    let session = Session::open(dir.clone()).unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut fixture = iec61850::Fixture::start(port).unwrap();
    session
        .submit(Command::Save(Profile {
            name: "Local fixture".into(),
            host: "127.0.0.1".into(),
            port,
            ..Profile::default()
        }))
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let server = mcp::Server::start(session.clone(), &dir).unwrap();
    let mut child = Process::new(env!("CARGO_BIN_EXE_energy-protocol-studio"))
        .arg("mcp")
        .env("EPT_CONFIG_DIR", &dir)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    let (tx, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in output.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut client = Client {
        child,
        lines,
        id: 0,
    };
    client.request(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},
        "clientInfo":{"name":"fixture","version":"1"}}),
    );
    client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let list = client.tool("list_profiles", json!({}));
    client.tool("connect", json!({"id":list["items"][0]["id"]}));
    assert!(session.snapshot().connected);
    let result = client.tool("iec61850_browse", json!({}));
    assert!(
        result["names"]
            .as_array()
            .unwrap()
            .contains(&json!("SyntheticLD0"))
    );
    let point = json!({"reference":"SyntheticLD0/GGIO1.Values.mag","fc":"MX"});
    client.tool("watch_add", point.clone());
    assert_eq!(session.snapshot().watches.len(), 1);
    let result = client.tool("iec61850_read", point.clone());
    assert_eq!(result["value"], "12.25");
    assert_eq!(result["quality"], 0);
    assert_eq!(
        session.snapshot().watches[0].latest.as_ref().unwrap().value,
        "12.25"
    );
    assert_eq!(
        client.tool("get_samples", json!({"limit":1}))["items"][0],
        result
    );
    client.tool("watch_start", json!({}));
    assert!(session.snapshot().polling);
    // Only a local desktop command starts the simulator. These reads use
    // the same session as the still-active MMS polling operation.
    assert_eq!(client.tool("goose_get_status", json!({}))["running"], false);
    assert_eq!(client.tool("goose_list_streams", json!({}))["total"], 0);
    let monitor = session.goose();
    let local = |cmd| {
        monitor
            .submit(cmd)
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap()
    };
    local(engine::goose::Command::Lab);
    let start = std::time::Instant::now();
    while monitor.snapshot().streams.len() != 3 {
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    }
    let streams = client.tool("goose_list_streams", json!({"limit":1}));
    assert_eq!(streams["source"], "lab");
    assert_eq!(streams["total"], 3);
    assert_eq!(streams["next_offset"], 1);
    let id = streams["items"][0]["stream_id"].as_u64().unwrap();
    let detail = client.tool("goose_get_stream", json!({"stream_id":id}));
    assert_eq!(detail["app_id"], 0x1001);
    assert_eq!(detail["simulation"], true);
    assert_eq!(detail["value_count"], 3);
    let data = client.tool(
        "goose_get_dataset",
        json!({"stream_id":id,"limit":1,"offset":1}),
    );
    assert_eq!(data["items"][0]["data"]["type"], "unsigned");
    assert_eq!(data["next_offset"], 2);
    assert_eq!(data["labels"], json!([null]));
    assert_eq!(data["mapping"]["mapped"], false);
    check_scl(&session, &mut client, id);
    check_reports(&session, &mut client, &mut fixture);
    let events = client.tool("goose_get_events", json!({"offset":1,"limit":1}));
    assert_eq!(events["items"][0]["stream_id"], id);
    assert_eq!(events["items"][0]["kind"], "discovered");
    assert!(
        client.tool("goose_get_statistics", json!({}))["frames"]
            .as_u64()
            .unwrap()
            >= 3
    );
    assert_eq!(
        client.tool("goose_simulator_status", json!({}))["active"],
        true
    );
    local(engine::goose::Command::Stop);
    let frozen = client.tool("goose_get_stream", json!({"stream_id":id}));
    assert_eq!(frozen["source"], "lab");
    assert_eq!(frozen["running"], false);
    local(engine::goose::Command::Lab);
    let stale = client.request(
        "tools/call",
        json!({"name":"goose_get_stream","arguments":{"stream_id":id}}),
    );
    assert_eq!(stale["isError"], true);
    local(engine::goose::Command::Stop);
    assert!(session.snapshot().polling);
    client.tool("watch_stop", json!({}));
    client.tool("watch_remove", point);
    assert!(session.snapshot().watches.is_empty());
    client.tool("disconnect", json!({}));
    assert!(!session.snapshot().connected);
    drop(server);
    // Keep stdin open. Disabling MCP should end the relay independently.
    assert!(matches!(
        client.lines.recv_timeout(Duration::from_secs(5)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    assert!(client.child.wait().unwrap().success());
}

fn check_scl(session: &Session, client: &mut Client, id: u64) {
    use engine::scl::Catalog;
    client.rejected("scl_get_catalog", json!({"path":"docs/goose-lab.scd"}));
    client.rejected("scl_open", json!({"path":"docs/goose-lab.scd"}));
    assert_eq!(client.tool("scl_get_catalog", json!({}))["loaded"], false);
    let store = session.scl();
    let catalog = || Catalog::parse(include_str!("../../../docs/goose-lab.scd")).unwrap();
    store.replace(catalog());
    let loaded = client.tool("scl_get_catalog", json!({"limit":1}));
    let generation = loaded["generation"].as_u64().unwrap();
    assert_eq!(loaded["items"][0]["ied"], "Bay");
    assert!(loaded["selected"].is_null());
    store.select(generation, 0).unwrap();
    let ap = json!({"generation":generation,"access_point":0,"limit":1,"offset":1});
    let info = client.tool("scl_get_access_point", ap.clone());
    assert_eq!(info["datasets"]["items"][0]["index"], 1);
    assert_eq!(info["goose"]["next_offset"], 2);
    let dataset =
        json!({"generation":generation,"access_point":0,"dataset":0,"offset":1,"limit":1});
    let members = client.tool("scl_get_dataset", dataset.clone());
    assert_eq!(members["next_offset"], 2);
    let data = client.tool(
        "goose_get_dataset",
        json!({"stream_id":id,"limit":1,"offset":1}),
    );
    assert_eq!(data["mapping"]["mapped"], true);
    assert_eq!(data["mapping"]["generation"], generation);
    assert_eq!(data["items"][0]["data"]["type"], "unsigned");
    assert_eq!(data["labels"][0], members["items"][0]["label"]);
    assert!(data["labels"][0].is_string());
    store.replace(catalog());
    client.rejected("scl_get_access_point", ap);
    store.unload();
    client.rejected("scl_get_dataset", dataset);
    assert_eq!(
        client.tool("goose_get_dataset", json!({"stream_id":id}))["labels"],
        json!([null, null, null])
    );
}

fn check_reports(session: &Session, client: &mut Client, fixture: &mut iec61850::Fixture) {
    let reference = "SyntheticLD0/GGIO1.RP.Events01";
    let desktop = |cmd| {
        session
            .submit(cmd)
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
    };
    let writes = |server: &iec61850::Fixture| {
        server
            .access()
            .into_iter()
            .filter(|line| line.starts_with("write "))
            .collect::<Vec<_>>()
    };
    assert_eq!(client.tool("reports_list_blocks", json!({}))["total"], 0);
    desktop(Command::ReportDiscover);
    let blocks = client.tool("reports_list_blocks", json!({"limit":1,"offset":1}));
    assert_eq!(blocks["items"], json!([reference]));
    desktop(Command::ReportInspect(reference.into()));
    let status = client.tool("reports_get_status", json!({}));
    assert_eq!(status["inspected"], reference);
    let inspection_id = status["inspection_id"].as_u64().unwrap();
    let args = json!({"inspection_id":inspection_id,"reference":reference,"limit":1});
    let block = client.tool("reports_get_block", args.clone());
    assert_eq!(block["source"], "inspection");
    assert_eq!(block["members"]["next_offset"], 1);
    assert_eq!(block["members"]["total"], 2);
    client.rejected("reports_start", args.clone());
    client.rejected(
        "reports_get_block",
        json!({"inspection_id":inspection_id,"reference":reference,"enable":true}),
    );
    assert!(writes(fixture).is_empty());
    desktop(Command::ReportStart {
        reference: reference.into(),
        inspection_id,
    });
    client.rejected("reports_get_block", args);
    let active = client.tool("reports_get_status", json!({}));
    assert_eq!(active["active"], reference);
    let current = json!({"inspection_id":active["inspection_id"],"reference":reference,"offset":1});
    assert_eq!(
        client.tool("reports_get_block", current.clone())["source"],
        "start"
    );
    client.rejected("disconnect", json!({}));
    client.rejected("connect", json!({"id":session.snapshot().active}));
    client.rejected("reports_stop", json!({}));
    assert!(
        session.snapshot().connected
            && session.snapshot().polling
            && session.goose().snapshot().running
    );
    fixture.update(111.);
    let start = std::time::Instant::now();
    while session.report_events().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    }
    let events = client.tool("reports_get_events", json!({"limit":1}));
    let first = &events["items"][0];
    assert_eq!(first["reference"], reference);
    assert_eq!(first["members"]["items"][0]["value"], "111");
    let end = client.tool(
        "reports_get_events",
        json!({"member_offset":1,"event_id":first["id"]}),
    );
    assert_eq!(end["items"][0]["members"]["items"], json!([]));
    client.rejected("reports_get_events", json!({"event_id":0}));
    assert_eq!(
        writes(fixture),
        ["write Events01.Resv", "write Events01.RptEna"]
    );
    desktop(Command::ReportStop);
    client.rejected("reports_get_block", current);
    assert!(client.tool("reports_get_status", json!({}))["active"].is_null());
    assert_eq!(
        client.tool("reports_get_events", json!({"offset":1}))["items"],
        json!([])
    );
    assert_eq!(
        writes(fixture),
        [
            "write Events01.Resv",
            "write Events01.RptEna",
            "write Events01.RptEna",
            "write Events01.Resv"
        ]
    );
}
