use super::{Config, Frame, LIMIT, Oid, Operation, SecurityLevel, Value, VarBind, Version};
use crate::now_utc;
use async_snmp::{
    Auth, ClientBuilder, CommandContext, Error, ResponseMetadata, ResponseShapePolicy, Retry,
    RunningUdpEndpoint, TransportObserver, UdpClient, UdpEndpoint, UsmConfig, v3::ReportStatus,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{net::lookup_host, sync::mpsc, time::timeout};

pub(super) struct Peer {
    client: UdpClient,
    observer: TransportObserver,
    _endpoint: RunningUdpEndpoint,
}

impl Peer {
    pub(super) async fn connect(config: Config) -> Result<Self, String> {
        let wait = Duration::from_millis(config.timeout_ms.into());
        let peer = timeout(wait, lookup_host((config.host.as_str(), config.port)))
            .await
            .map_err(|_| "Host resolution timed out")?
            .map_err(|_| "Cannot resolve UDP host")?
            .map(|mut addr| {
                addr.set_ip(addr.ip().to_canonical());
                addr
            })
            .find(|addr| {
                !addr.ip().is_unspecified()
                    && !addr.ip().is_multicast()
                    && !matches!(addr.ip(),std::net::IpAddr::V4(v4) if v4.is_broadcast())
            })
            .ok_or("Specify a unicast UDP target")?;
        let auth = match config.version {
            Version::V2c => Auth::v2c(config.community),
            Version::V3 => {
                let user = UsmConfig::new(config.username);
                let credentials = match config.level {
                    SecurityLevel::NoAuthNoPriv => user,
                    SecurityLevel::AuthNoPriv => user
                        .auth(config.auth, config.auth_password)
                        .map_err(|_| "Invalid authentication settings")?,
                    SecurityLevel::AuthPriv => user
                        .auth_priv(
                            config.auth,
                            config.auth_password,
                            config.privacy,
                            config.priv_password,
                        )
                        .map_err(|_| "Invalid authentication or privacy settings")?,
                };
                Auth::from(credentials)
            }
        };
        // Only counters are needed. Do not store packet data or delivery events.
        let (observer, _) =
            TransportObserver::channel(1).map_err(|_| "Cannot create UDP observer")?;
        let endpoint = UdpEndpoint::builder()
            .bind(if peer.is_ipv6() {
                "[::]:0"
            } else {
                "0.0.0.0:0"
            })
            .observer(observer.clone())
            .spawn()
            .await
            .map_err(|_| "Cannot bind UDP socket")?;
        let handle = endpoint
            .endpoint()
            .handle(peer)
            .map_err(|_| "Cannot prepare UDP peer")?
            .strict_source(true);
        let mut builder = ClientBuilder::new(auth)
            .request_timeout(wait)
            .exchange_timeout(Some(wait * (config.retries + 1)))
            .send_timeout(wait)
            .retry(Retry::fixed(config.retries, Duration::ZERO).map_err(|_| "Invalid retry count")?)
            .max_oids_per_request(LIMIT)
            .response_shape_policy(ResponseShapePolicy::Strict);
        if config.version == Version::V3 {
            builder = builder.command_context(CommandContext::authoritative(config.context));
        }
        let client = builder
            .with_peer(handle)
            .map_err(|_| "Cannot prepare SNMP session with these settings")?;
        Ok(Self {
            client,
            observer,
            _endpoint: endpoint,
        })
    }

    async fn read(
        &self,
        query: &Query,
        oids: &[Oid],
    ) -> async_snmp::Result<(Vec<VarBind>, ResponseMetadata)> {
        let response = match query.operation {
            Operation::Get | Operation::Watch => self.client.get_many(oids).await?,
            Operation::GetNext | Operation::Walk => self.client.get_next_many(oids).await?,
            Operation::GetBulk | Operation::BulkWalk => {
                let non_repeaters = if query.operation == Operation::BulkWalk {
                    0
                } else {
                    query.non_repeaters
                };
                let response = self
                    .client
                    .get_bulk(oids, non_repeaters, query.max_repetitions)
                    .await?;
                return Ok((response.varbinds, response.metadata));
            }
        };
        Ok((response.varbinds, response.metadata))
    }
}

pub(super) enum Event {
    Connected(Result<Peer, String>),
    Tx(Frame),
    Outcome {
        frame: Frame,
        sent: u64,
        rows: usize,
        watched: Vec<Oid>,
    },
    Done(Result<String, String>, Duration),
}

pub(super) struct Query {
    pub operation: Operation,
    pub oids: Vec<Oid>,
    pub non_repeaters: u32,
    pub max_repetitions: u32,
    pub row_limit: usize,
    pub test_agent: bool,
}

impl Query {
    pub(super) fn validate(&self) -> Result<(), String> {
        if !(1..=LIMIT).contains(&self.oids.len())
            || self.oids.iter().any(|oid| oid.validate_for_wire().is_err())
        {
            return Err("Supply 1–256 valid OIDs".into());
        }
        if matches!(self.operation, Operation::Walk | Operation::BulkWalk)
            && (self.oids.len() != 1 || !(1..=10_000).contains(&self.row_limit))
        {
            return Err("Walk requires one subtree and a row limit of 1–10000".into());
        }
        if matches!(self.operation, Operation::GetBulk | Operation::BulkWalk)
            && !(1..=100).contains(&self.max_repetitions)
        {
            return Err("Use 1–100 max repetitions".into());
        }
        if self.operation == Operation::GetBulk && self.non_repeaters as usize > self.oids.len() {
            return Err("Non-repeaters exceeds the number of OIDs".into());
        }
        Ok(())
    }
}

// Only protocol codes are shown. Backend diagnostics can contain user data.
fn describe(error: &Error) -> String {
    match error.exchange_source() {
        Error::Snmp {
            status, location, ..
        } => format!("Agent error {status:?} at index {}", location.raw_index()),
        Error::Timeout(_) => "Timeout waiting for an accepted response".into(),
        Error::Report { status, .. } => describe_report(status),
        Error::ResponseShape { .. } | Error::BulkResponseShape { .. } => {
            "Unexpected response OIDs or cardinality".into()
        }
        other => format!("SNMP {} error", other.kind().as_str()),
    }
}

fn describe_report(status: &ReportStatus) -> String {
    use async_snmp::v3::report_oids as oids;
    let (name, oid, advice) = match status {
        ReportStatus::UnsupportedSecurityLevel { .. } => (
            "usmStatsUnsupportedSecLevels",
            oids::unsupported_sec_levels(),
            "Check the configured security level for this user.",
        ),
        ReportStatus::NotInTimeWindow { .. } => (
            "usmStatsNotInTimeWindows",
            oids::not_in_time_windows(),
            "Reconnect to synchronize the engine clock.",
        ),
        ReportStatus::UnknownUserName { .. } => (
            "usmStatsUnknownUserNames",
            oids::unknown_user_names(),
            "Check the username and its case.",
        ),
        ReportStatus::UnknownEngineId { .. } => (
            "usmStatsUnknownEngineIDs",
            oids::unknown_engine_ids(),
            "Reconnect to rediscover the agent engine ID.",
        ),
        ReportStatus::WrongDigest { .. } => (
            "usmStatsWrongDigests",
            oids::wrong_digests(),
            "Check the authentication algorithm and password.",
        ),
        ReportStatus::DecryptionError { .. } => (
            "usmStatsDecryptionErrors",
            oids::decryption_errors(),
            "Check the privacy algorithm and password.",
        ),
        ReportStatus::UnknownPduHandler { .. } => (
            "snmpUnknownPDUHandlers",
            oids::unknown_pdu_handlers(),
            "Check that the agent supports this operation.",
        ),
        ReportStatus::UnknownContext { .. } => (
            "snmpUnknownContexts",
            oids::unknown_contexts(),
            "Check the context name.",
        ),
        _ => return "Unrecognized SNMPv3 report".into(),
    };
    format!("SNMPv3 report • {status}. {advice} {name}.0 ({oid})")
}

pub(super) async fn run(peer: Arc<Peer>, query: Query, tx: mpsc::Sender<Event>) {
    let started = Instant::now();
    let result = execute(&peer, query, &tx).await;
    let _ = tx.send(Event::Done(result, started.elapsed())).await;
}

async fn execute(peer: &Peer, mut q: Query, tx: &mpsc::Sender<Event>) -> Result<String, String> {
    let walking = matches!(q.operation, Operation::Walk | Operation::BulkWalk);
    let mut total = 0;
    let mut cursor = q.oids[0].clone();
    let mut walk_bytes = 0;
    let mut watch_error = None;
    loop {
        let operation = q.operation;
        let oids = if walking {
            std::slice::from_ref(&cursor)
        } else if operation == Operation::Watch {
            &q.oids[total..(total + 16).min(q.oids.len())]
        } else {
            &q.oids
        };
        let watched = if operation == Operation::Watch {
            oids.to_vec()
        } else {
            Vec::new()
        };
        let request = Frame {
            id: 0,
            time: now_utc(),
            operation,
            tx: true,
            received: false,
            bytes: 0,
            status: "Pending".into(),
            latency: None,
            bindings: oids.iter().cloned().map(VarBind::null).collect(),
        };
        tx.send(Event::Tx(request)).await.map_err(|_| "Cancelled")?;
        let before = peer.observer.stats().sent_message_bytes;
        let start = Instant::now();
        let reply = peer.read(&q, oids).await;
        let elapsed = start.elapsed();
        let sent = peer
            .observer
            .stats()
            .sent_message_bytes
            .saturating_sub(before);
        let meta = match &reply {
            Ok((_, meta)) => Some(meta),
            Err(error) => error.response_metadata(),
        };
        let bytes = meta
            .into_iter()
            .flat_map(|m| &m.received_messages)
            .map(|r| r.info.received_len() as u64)
            .sum::<u64>();
        let received = reply.is_ok()
            || matches!(&reply,Err(e) if matches!(e.exchange_source(),Error::Snmp{..}|Error::Report{..}|Error::ResponseShape{..}|Error::BulkResponseShape{..}));
        let (bindings, mut error) = match reply {
            Ok((rows, _)) => (rows, None),
            Err(e) => (Vec::new(), Some(describe(&e))),
        };
        let mut rows = bindings.len();
        let mut stop = false;
        let mut test_status = None;
        if q.test_agent && error.is_none() {
            match agent_result(operation, &oids[0], &bindings) {
                Ok(status) => test_status = status,
                Err(reason) => error = Some(reason),
            }
            // Keep missing and invalid responses in Traffic only.
            rows = usize::from(test_status.is_some());
        }
        if walking && error.is_none() {
            // Bound the retained payload as well as the number of rows.
            walk_bytes += bytes;
            if walk_bytes > 16 * 1024 * 1024 {
                error = Some("Walk exceeded 16 MiB".into());
                rows = 0;
            } else {
                match walk_page(&q.oids[0], &mut cursor, &bindings, q.row_limit - total) {
                    Ok((count, end)) => {
                        rows = count;
                        stop = end;
                    }
                    Err(e) => {
                        error = Some(e);
                        rows = 0;
                    }
                }
            }
        }
        let frame = Frame {
            id: 0,
            time: now_utc(),
            operation,
            tx: false,
            received,
            bytes,
            latency: Some(elapsed),
            status: error.clone().unwrap_or_else(|| match bindings.len() {
                1 => "1 binding".into(),
                count => format!("{count} bindings"),
            }),
            bindings,
        };
        tx.send(Event::Outcome {
            frame,
            sent,
            rows,
            watched,
        })
        .await
        .map_err(|_| "Cancelled")?;
        if operation == Operation::Watch {
            if error.is_some() {
                watch_error = error;
            }
            total = (total + 16).min(q.oids.len());
            if total < q.oids.len() {
                continue;
            }
            if let Some(e) = watch_error {
                return Err(e);
            }
        } else {
            if let Some(e) = error {
                return Err(e);
            }
            if q.test_agent {
                if let Some(status) = test_status {
                    return Ok(status);
                }
                q.operation = Operation::GetNext;
                q.oids[0] = Oid::new([1, 3, 6, 1, 4, 1]);
                continue;
            }
            total += rows;
            if walking && total == q.row_limit {
                return Ok(format!("{operation} • row limit reached ({total})"));
            }
            if walking && !stop {
                continue;
            }
        }
        return Ok(operation.row_status(total));
    }
}

/// Only an explicit missing uptime instance permits a second exchange.
fn agent_result(
    op: Operation,
    requested: &Oid,
    bindings: &[VarBind],
) -> Result<Option<String>, String> {
    let [vb] = bindings else {
        return Err("Expected one binding from the agent".into());
    };
    if op == Operation::Get {
        if vb.oid != *requested {
            return Err("Unexpected response OID for sysUpTime.0".into());
        }
        return match vb.value {
            Value::NoSuchObject | Value::NoSuchInstance => Ok(None),
            Value::TimeTicks(_) => Ok(Some(format!(
                "Agent verified • GET sysUpTime.0 ({requested})"
            ))),
            _ => Err("Expected a TimeTicks value for sysUpTime.0".into()),
        };
    }
    if op != Operation::GetNext
        || vb.oid <= *requested
        || vb.oid.validate_for_wire().is_err()
        || vb.value.is_exception()
        || matches!(vb.value, Value::Null)
    {
        return Err(format!(
            "sysUpTime.0 unavailable. GETNEXT returned no readable object after {requested}."
        ));
    }
    Ok(Some(format!(
        "Agent verified • sysUpTime.0 unavailable • GETNEXT returned {}",
        vb.oid
    )))
}

fn walk_page(
    root: &Oid,
    cursor: &mut Oid,
    bindings: &[VarBind],
    remaining: usize,
) -> Result<(usize, bool), String> {
    if bindings.is_empty() {
        return Err("Walk returned no bindings".into());
    }
    for (i, binding) in bindings.iter().enumerate() {
        if i == remaining || binding.value.is_exception() || !binding.oid.starts_with(root) {
            return Ok((i, true));
        }
        if binding.oid <= *cursor {
            return Err("Walk returned a non-increasing OID".into());
        }
        cursor.clone_from(&binding.oid);
    }
    Ok((bindings.len(), false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_test_rejects_unusable_or_mismatched_bindings() {
        let root = Oid::new([1, 3, 6, 1, 4, 1]);
        let next = root.child(32473);
        for binding in [
            VarBind::new(next.clone(), Value::NoSuchObject),
            VarBind::new(next.clone(), Value::NoSuchInstance),
            VarBind::null(next),
            VarBind::new(root.clone(), Value::Integer(1)),
        ] {
            assert!(agent_result(Operation::GetNext, &root, &[binding]).is_err());
        }
        let uptime = async_snmp::notification::oids::sys_uptime();
        for binding in [
            VarBind::new(root, Value::NoSuchObject),
            VarBind::new(uptime.clone(), Value::EndOfMibView),
            VarBind::new(uptime.clone(), Value::Integer(1)),
        ] {
            assert!(agent_result(Operation::Get, &uptime, &[binding]).is_err());
        }
    }

    #[test]
    fn standard_reports_include_action_and_oid_but_unknown_values_are_omitted() {
        for (report, name, instance, advice) in [
            (
                ReportStatus::UnknownUserName { counter: 1 },
                "usmStatsUnknownUserNames",
                3,
                "username",
            ),
            (
                ReportStatus::WrongDigest { counter: 1 },
                "usmStatsWrongDigests",
                5,
                "authentication",
            ),
            (
                ReportStatus::DecryptionError { counter: 1 },
                "usmStatsDecryptionErrors",
                6,
                "privacy",
            ),
        ] {
            let text = describe_report(&report);
            assert!(text.contains(&format!("{name}.0 (1.3.6.1.6.3.15.1.1.{instance}.0)")));
            assert!(text.contains(advice));
        }
        let unknown = ReportStatus::Other {
            oid: Oid::from_slice(&[1, 3, 6]),
            value: Value::OctetString("synthetic".into()),
        };
        assert_eq!(describe_report(&unknown), "Unrecognized SNMPv3 report");
    }

    #[test]
    fn walk_stops_before_exceptions_and_rejects_stalls() {
        let root = Oid::from_slice(&[1, 3, 6]);
        let mut cursor = root.clone();
        let vb = VarBind::new(root.child(1), Value::Integer(1));
        let end = VarBind::new(root.child(1), Value::EndOfMibView);
        assert_eq!(
            walk_page(&root, &mut cursor, &[vb.clone(), end], 10),
            Ok((1, true))
        );
        assert!(walk_page(&root, &mut cursor, &[vb], 10).is_err());
        assert!(walk_page(&root, &mut cursor, &[], 10).is_err());
    }
}
