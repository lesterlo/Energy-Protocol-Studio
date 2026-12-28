use engine::{
    Command, Point, Reply, Session,
    goose::{Snapshot, Source, Stream},
};
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult as Output, ServerCapabilities, ServerConfig},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProfileId {
    /// ID from list_profiles. Connections cannot use an arbitrary host.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Browse {
    /// Logical device name. Omit to list logical devices.
    domain: Option<String>,
    /// Opaque cursor from the previous page for the same domain.
    after: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Address {
    /// IEC 61850 object reference, for example LD0/GGIO1.Ind1.stVal
    reference: String,
    /// Functional constraint, for example ST or MX
    fc: String,
}

impl From<Address> for Point {
    fn from(value: Address) -> Self {
        Point {
            reference: value.reference,
            fc: value.fc,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Page {
    /// Zero-based start index. The default is 0.
    offset: Option<usize>,
    /// Number of entries to return (1–100, default 50).
    limit: Option<usize>,
}

impl Page {
    fn of<T: Serialize>(&self, items: &[T]) -> Output {
        Output::structured(self.items(items))
    }

    fn range<T>(&self, items: &[T]) -> std::ops::Range<usize> {
        let start = self.offset.unwrap_or_default().min(items.len());
        let end = start
            .saturating_add(self.limit.unwrap_or(50).clamp(1, 100))
            .min(items.len());
        start..end
    }

    fn items<T: Serialize>(&self, items: &[T]) -> Value {
        let range = self.range(items);
        Self::payload(items.len(), range.end, &items[range])
    }

    fn map<T>(&self, items: &[T], f: impl Fn(usize, &T) -> Value) -> Value {
        let range = self.range(items);
        let end = range.end;
        let rows = range.map(|i| f(i, &items[i])).collect::<Vec<_>>();
        Self::payload(items.len(), end, rows)
    }

    fn payload(total: usize, end: usize, rows: impl Serialize) -> Value {
        json!({
            "items": rows,
            "total": total,
            "next_offset": (end < total).then_some(end),
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AccessPoint {
    /// Loaded file generation from scl_get_catalog.
    generation: u64,
    /// Zero-based access point index from scl_get_catalog.
    access_point: usize,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SclDataset {
    generation: u64,
    access_point: usize,
    /// Zero-based dataset index from scl_get_access_point.
    dataset: usize,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReportBlock {
    /// Current snapshot ID from reports_get_status.
    inspection_id: u64,
    /// Inspected or active reference from reports_get_status.
    reference: String,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReportEvents {
    offset: Option<usize>,
    limit: Option<usize>,
    /// Optional retained event ID. Omit to list events.
    event_id: Option<u64>,
    /// First included member of each event to return, ten per page.
    member_offset: Option<usize>,
}

fn stale_scl() -> Output {
    Output::structured_error(
        json!({"error":"Unknown or stale SCL index. Refresh scl_get_catalog."}),
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StreamId {
    /// Numeric stream ID from goose_list_streams in this desktop session.
    stream_id: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Dataset {
    /// Numeric stream ID from goose_list_streams in this desktop session.
    stream_id: u64,
    /// Zero-based index of the first top-level dataset member.
    offset: Option<usize>,
    /// Number of members to return (1–100, default 50).
    limit: Option<usize>,
}

// Retained values can be read long after stop. Include provenance and
// liveness in each result, independently of the packet simulation flags.
fn goose_result(s: &Snapshot, mut result: Value) -> Output {
    let (source, interface) = match &s.source {
        Some(Source::Live(name)) => (Some("live"), Some(name)),
        Some(Source::Lab) => (Some("lab"), None),
        None => (None, None),
    };
    result["running"] = json!(s.running);
    result["source"] = json!(source);
    result["interface"] = json!(interface);
    Output::structured(result)
}

fn stream_info(s: &Stream) -> Value {
    let f = &s.frame;
    json!({
        "stream_id":s.id,"go_cb_ref":f.go_cb_ref,"app_id":f.app_id,"src":f.src,"dst":f.dst,
        "vlan":f.vlan,"st_num":f.st_num,"sq_num":f.sq_num,"ttl_ms":f.ttl_ms,
        "age_ms":s.age_ms,"observed":s.observed,"health":s.health,"frames":s.frames,
        "gaps":s.gaps,"paused":s.paused
    })
}

fn missing_stream() -> Output {
    Output::structured_error(json!({"error":"Unknown stream ID. Refresh goose_list_streams."}))
}

#[derive(Clone)]
pub struct Tools {
    session: Session,
    tool_router: ToolRouter<Self>,
}

impl Tools {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            tool_router: Self::tool_router(),
        }
    }

    fn goose_snapshot(&self, tool: &str) -> Snapshot {
        self.session.log_mcp(tool);
        self.session.goose().snapshot()
    }

    async fn execute(&self, cmd: Command) -> Output {
        let reply = self.session.submit_mcp(cmd);
        let result = tokio::task::spawn_blocking(move || reply.recv()).await;
        match result {
            Ok(Ok(Ok(Reply::Ok))) => Output::structured(json!({"ok": true})),
            Ok(Ok(Ok(Reply::Sample(sample)))) if sample.error.is_some() => {
                Output::structured_error(json!(sample))
            }
            Ok(Ok(Ok(Reply::Sample(sample)))) => Output::structured(json!(sample)),
            Ok(Ok(Ok(Reply::Page { names, more }))) => {
                let after = names.last().filter(|_| more);
                Output::structured(json!({"names": names, "more": more, "after": after}))
            }
            Ok(Ok(Err(error))) => Output::structured_error(json!({"error": error})),
            _ => Output::structured_error(json!({"error": "Session unavailable"})),
        }
    }
}

#[tool_router]
impl Tools {
    /// Inspect the desktop GOOSE source, running state and retained counts.
    #[tool(annotations(read_only_hint = true))]
    fn goose_get_status(&self) -> Output {
        let s = self.goose_snapshot("goose_get_status");
        goose_result(
            &s,
            json!({"stream_count":s.streams.len(),"event_count":s.events.len()}),
        )
    }

    /// List retained GOOSE streams. IDs change when a source starts or the lab resets.
    #[tool(annotations(read_only_hint = true))]
    fn goose_list_streams(&self, Parameters(page): Parameters<Page>) -> Output {
        let s = self.goose_snapshot("goose_list_streams");
        let rows = s.streams.iter().map(stream_info).collect::<Vec<_>>();
        goose_result(&s, page.items(&rows))
    }

    /// Get GOOSE stream metadata and packet flags. Use goose_get_dataset for decoded values.
    #[tool(annotations(read_only_hint = true))]
    fn goose_get_stream(&self, Parameters(id): Parameters<StreamId>) -> Output {
        let s = self.goose_snapshot("goose_get_stream");
        let Some(stream) = s.streams.iter().find(|v| v.id == id.stream_id) else {
            return missing_stream();
        };
        let f = &stream.frame;
        let mut result = stream_info(stream);
        result["go_id"] = json!(f.go_id);
        result["data_set"] = json!(f.data_set);
        result["conf_rev"] = json!(f.conf_rev);
        result["test"] = json!(f.test);
        result["simulation"] = json!(f.simulation);
        result["nds_com"] = json!(f.nds_com);
        result["timestamp_ms"] = json!(f.timestamp_ms);
        result["value_count"] = json!(f.values.len());
        goose_result(&s, result)
    }

    /// Page through the latest decoded GOOSE dataset in wire order.
    #[tool(annotations(read_only_hint = true))]
    fn goose_get_dataset(&self, Parameters(p): Parameters<Dataset>) -> Output {
        let s = self.goose_snapshot("goose_get_dataset");
        let Some(stream) = s.streams.iter().find(|v| v.id == p.stream_id) else {
            return missing_stream();
        };
        let page = Page {
            offset: p.offset,
            limit: p.limit,
        };
        let mut result = page.items(&stream.frame.values);
        let scl = self.session.scl().snapshot();
        let mapping = scl.mapping(&stream.frame);
        let labels = page
            .range(&stream.frame.values)
            .map(|i| {
                mapping
                    .as_ref()
                    .ok()
                    .and_then(|m| m.get(i))
                    .map(|m| &m.label)
            })
            .collect::<Vec<_>>();
        result["labels"] = json!(labels);
        result["mapping"] = json!({"generation":scl.generation, "selected":scl.selected,
            "mapped":mapping.is_ok(), "reason":mapping.err()});
        result["stream_id"] = json!(stream.id);
        result["st_num"] = json!(stream.frame.st_num);
        result["sq_num"] = json!(stream.frame.sq_num);
        result["data_set"] = json!(stream.frame.data_set);
        result["observed"] = json!(stream.observed);
        goose_result(&s, result)
    }

    /// List retained GOOSE events in chronological order.
    #[tool(annotations(read_only_hint = true))]
    fn goose_get_events(&self, Parameters(page): Parameters<Page>) -> Output {
        let s = self.goose_snapshot("goose_get_events");
        let events = s.events.iter().map(AsRef::as_ref).collect::<Vec<_>>();
        goose_result(&s, page.items(&events))
    }

    /// Inspect GOOSE frame, capture and stream counters for the current or last run.
    #[tool(annotations(read_only_hint = true))]
    fn goose_get_statistics(&self) -> Output {
        let s = self.goose_snapshot("goose_get_statistics");
        goose_result(&s, json!(s.stats))
    }

    /// Inspect the in-memory lab. Only the desktop can start it or change its streams.
    #[tool(annotations(read_only_hint = true))]
    fn goose_simulator_status(&self) -> Output {
        let s = self.goose_snapshot("goose_simulator_status");
        let lab = s.source == Some(Source::Lab);
        let streams = s
            .streams
            .iter()
            .filter(|_| lab)
            .map(|v| json!({"stream_id":v.id,"paused":v.paused}))
            .collect::<Vec<_>>();
        goose_result(&s, json!({"active":lab && s.running,"streams":streams}))
    }

    /// Inspect the local desktop SCL catalog. Access points and diagnostics use the same page.
    #[tool(annotations(read_only_hint = true))]
    fn scl_get_catalog(&self, Parameters(page): Parameters<Page>) -> Output {
        self.session.log_mcp("scl_get_catalog");
        let s = self.session.scl().snapshot();
        let catalog = s.catalog.as_deref();
        let aps = catalog.map_or(&[][..], |c| c.access_points.as_slice());
        let diagnostics = catalog.map_or(&[][..], |c| c.diagnostics.as_slice());
        let mut result = page.map(aps, |index, ap| {
            json!({
                "index":index,"ied":ap.ied,"name":ap.name,"ambiguous":ap.ambiguous,
                "device_count":ap.devices.len(),"dataset_count":ap.datasets.len(),
                "goose_count":ap.goose.len(),"report_count":ap.reports.len()
            })
        });
        result["diagnostics"] = page.items(diagnostics);
        result["loaded"] = json!(catalog.is_some());
        result["generation"] = json!(s.generation);
        result["selected"] = json!(s.selected);
        Output::structured(result)
    }

    /// Inspect one SCL access point. Each list uses the supplied offset and limit.
    #[tool(annotations(read_only_hint = true))]
    fn scl_get_access_point(&self, Parameters(p): Parameters<AccessPoint>) -> Output {
        self.session.log_mcp("scl_get_access_point");
        let s = self.session.scl().snapshot();
        let Some(ap) = s
            .catalog
            .as_ref()
            .filter(|_| s.generation == p.generation)
            .and_then(|c| c.access_points.get(p.access_point))
        else {
            return stale_scl();
        };
        let page = Page {
            offset: p.offset,
            limit: p.limit,
        };
        let datasets = page.map(&ap.datasets, |index,d|json!({
            "index":index,"reference":d.reference,"member_count":d.members.len(),"resolved":d.resolved
        }));
        Output::structured(json!({
            "generation":s.generation,"access_point":p.access_point,"ied":ap.ied,"name":ap.name,
            "ambiguous":ap.ambiguous,"devices":page.items(&ap.devices),"datasets":datasets,
            "goose":page.items(&ap.goose),"reports":page.items(&ap.reports)
        }))
    }

    /// Read ordered FCDA member labels for one local SCL dataset.
    #[tool(annotations(read_only_hint = true))]
    fn scl_get_dataset(&self, Parameters(p): Parameters<SclDataset>) -> Output {
        self.session.log_mcp("scl_get_dataset");
        let s = self.session.scl().snapshot();
        let Some(d) = s
            .catalog
            .as_ref()
            .filter(|_| s.generation == p.generation)
            .and_then(|c| c.access_points.get(p.access_point))
            .and_then(|ap| ap.datasets.get(p.dataset))
        else {
            return stale_scl();
        };
        let mut result = Page {
            offset: p.offset,
            limit: p.limit,
        }
        .items(&d.members);
        result["generation"] = json!(s.generation);
        result["access_point"] = json!(p.access_point);
        result["dataset"] = json!(p.dataset);
        result["reference"] = json!(d.reference);
        result["resolved"] = json!(d.resolved);
        Output::structured(result)
    }

    /// List the report block references last discovered on the desktop.
    #[tool(annotations(read_only_hint = true))]
    fn reports_list_blocks(&self, Parameters(page): Parameters<Page>) -> Output {
        self.session.log_mcp("reports_list_blocks");
        page.of(&self.session.reports().blocks)
    }

    /// Inspect desktop report monitoring, inspection and cleanup status.
    #[tool(annotations(read_only_hint = true))]
    fn reports_get_status(&self, Parameters(_): Parameters<Empty>) -> Output {
        self.session.log_mcp("reports_get_status");
        let r = self.session.reports();
        Output::structured(json!({
            "state":r.state,"warning":r.warning,"active":r.active,"inspection_id":r.inspection_id,
            "inspected":r.inspected.map(|b|b.reference),"block_count":r.blocks.len(),
            "event_count":r.event_count,"dropped":r.dropped
        }))
    }

    /// Read the desktop inspection or verified-at-start snapshot and page its live directory.
    #[tool(annotations(read_only_hint = true))]
    fn reports_get_block(&self, Parameters(p): Parameters<ReportBlock>) -> Output {
        self.session.log_mcp("reports_get_block");
        let r = self.session.reports();
        let Some((source, mut b)) = [("inspection", r.inspected), ("start", r.active_block)]
            .into_iter()
            .find_map(|(source, b)| {
                b.filter(|b| r.inspection_id == p.inspection_id && b.reference == p.reference)
                    .map(|b| (source, b))
            })
        else {
            return Output::structured_error(
                json!({"error":"Unknown or stale block. Refresh reports_get_status."}),
            );
        };
        let scl = self.session.scl().snapshot();
        let comparison = scl.compare(&b);
        let members = std::mem::take(&mut b.members);
        let mut result = json!(b);
        result["members"] = Page {
            offset: p.offset,
            limit: p.limit,
        }
        .items(&members);
        result["source"] = json!(source);
        result["inspection_id"] = json!(r.inspection_id);
        result["scl"] =
            json!({"generation":scl.generation,"selected":scl.selected,"comparison":comparison});
        Output::structured(result)
    }

    /// Page retained reports in chronological order. Pass an event ID to page its members.
    #[tool(annotations(read_only_hint = true))]
    fn reports_get_events(&self, Parameters(p): Parameters<ReportEvents>) -> Output {
        self.session.log_mcp("reports_get_events");
        let mut events = self.session.report_events();
        if let Some(id) = p.event_id {
            events.retain(|e| e.id == id);
            if events.is_empty() {
                return Output::structured_error(
                    json!({"error":"Unknown or expired report event."}),
                );
            }
        }
        let page = Page {
            offset: p.offset,
            limit: p.limit,
        };
        let members_page = Page {
            offset: p.member_offset,
            limit: Some(10),
        };
        let total = events.len();
        let range = page.range(&events);
        let end = range.end;
        let rows = events
            .drain(range)
            .map(|mut event| {
                let included = std::mem::take(&mut event.members);
                let mut row = json!(event);
                row["members"] = members_page.items(&included);
                row
            })
            .collect::<Vec<_>>();
        Output::structured(Page::payload(total, end, rows))
    }

    /// List saved profiles and their IDs. Watch points are available separately.
    #[tool]
    fn list_profiles(&self, Parameters(page): Parameters<Page>) -> Output {
        self.session.log_mcp("list_profiles");
        let profiles = self
            .session
            .snapshot()
            .profiles
            .into_iter()
            .map(|p| {
                json!({
                    "id": p.id, "name": p.name, "host": p.host, "port": p.port,
                    "poll_ms": p.poll_ms, "connect_ms": p.connect_ms, "request_ms": p.request_ms
                })
            })
            .collect::<Vec<_>>();
        page.of(&profiles)
    }

    /// Get the desktop's connection, polling and watch status.
    #[tool]
    fn get_status(&self) -> Output {
        self.session.log_mcp("get_status");
        let s = self.session.snapshot();
        Output::structured(json!({"active": s.active, "connected": s.connected,
            "polling": s.polling, "watch_count": s.watches.len(), "generation": s.generation}))
    }

    /// Connect the shared desktop session to a saved profile by ID.
    #[tool]
    async fn connect(&self, Parameters(p): Parameters<ProfileId>) -> Output {
        self.execute(Command::Connect(p.id)).await
    }

    /// Disconnect the shared desktop session.
    #[tool]
    async fn disconnect(&self) -> Output {
        self.execute(Command::Disconnect).await
    }

    /// List logical devices or the MMS names within a logical device. Follow after when more is true.
    #[tool]
    async fn iec61850_browse(&self, Parameters(p): Parameters<Browse>) -> Output {
        self.execute(Command::Browse {
            domain: p.domain,
            after: p.after,
        })
        .await
    }

    /// Read a single IEC 61850 value and available quality and time metadata.
    #[tool]
    async fn iec61850_read(&self, Parameters(p): Parameters<Address>) -> Output {
        self.execute(Command::Read(p.into())).await
    }

    /// Save a point to the active profile's watch list.
    #[tool]
    async fn watch_add(&self, Parameters(p): Parameters<Address>) -> Output {
        self.execute(Command::WatchAdd(p.into())).await
    }

    /// Remove a point from the active profile's watch list.
    #[tool]
    async fn watch_remove(&self, Parameters(p): Parameters<Address>) -> Output {
        self.execute(Command::WatchRemove(p.into())).await
    }

    /// List watch points and their latest samples.
    #[tool]
    fn watch_list(&self, Parameters(page): Parameters<Page>) -> Output {
        self.session.log_mcp("watch_list");
        page.of(&self.session.snapshot().watches)
    }

    /// Start polling the active profile's watch list.
    #[tool]
    async fn watch_start(&self) -> Output {
        self.execute(Command::Poll(true)).await
    }

    /// Pause polling the active profile's watch list.
    #[tool]
    async fn watch_stop(&self) -> Output {
        self.execute(Command::Poll(false)).await
    }

    /// List retained samples in chronological order.
    #[tool]
    fn get_samples(&self, Parameters(page): Parameters<Page>) -> Output {
        self.session.log_mcp("get_samples");
        page.of(&self.session.samples())
    }

    /// List desktop and MCP activity in chronological order.
    #[tool]
    fn get_activity_log(&self, Parameters(page): Parameters<Page>) -> Output {
        let result = page.of(&self.session.snapshot().log);
        self.session.log_mcp("get_activity_log");
        result
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}
