//! Read-only GOOSE monitor. One independent worker owns either the live
//! capture or the in-memory simulator. Only explicit local commands start it.
mod worker;
use crate::sample::{now, safe_cell, write_csv};
pub use iec61850::goose::{
    Data, Frame,
    capture::{Adapter, adapters, interfaces},
};
use serde::Serialize;
use std::{collections::VecDeque, path::Path, sync::Arc, time::Instant};
pub use worker::{Command, Monitor};

const MAX_STREAMS: usize = 256;
const MAX_EVENTS: usize = 1000;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Live(String),
    Lab,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Healthy,
    Gap,
    Expired,
}

#[derive(Debug, Clone)]
pub struct Stream {
    pub id: u64,
    pub frame: Arc<Frame>,
    pub observed: String,
    pub age_ms: u64,
    pub health: Health,
    pub frames: u64,
    pub gaps: u64,
    pub paused: bool,
    last: Instant,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Statistics {
    pub frames: u64,
    pub malformed: u64,
    pub duplicates: u64,
    pub out_of_order: u64,
    pub dropped: u64,
    pub over_capacity: u64,
    pub state_changes: u64,
    pub gaps: u64,
    pub expired: u64,
    pub recoveries: u64,
    pub configuration_changes: u64,
}

#[derive(Debug, Serialize)]
pub struct Event {
    pub observed: String,
    pub stream_id: Option<u64>,
    pub go_cb_ref: Option<String>,
    pub app_id: Option<u16>,
    pub st_num: Option<u32>,
    pub sq_num: Option<u32>,
    pub kind: &'static str,
    pub message: String,
    pub error: bool,
}

#[derive(Default, Clone)]
pub struct Snapshot {
    pub source: Option<Source>,
    pub running: bool,
    pub streams: Vec<Stream>,
    pub events: VecDeque<Arc<Event>>,
    pub stats: Statistics,
    next_id: u64,
}

fn receipt(at: Instant) -> String {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    (OffsetDateTime::now_utc() - at.elapsed())
        .format(&Rfc3339)
        .unwrap_or_else(|_| now())
}

impl Snapshot {
    fn event(
        &mut self,
        stream: Option<(u64, &Frame)>,
        kind: &'static str,
        message: impl Into<String>,
        error: bool,
    ) {
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Arc::new(Event {
            observed: now(),
            stream_id: stream.map(|(id, _)| id),
            go_cb_ref: stream.map(|(_, f)| f.go_cb_ref.clone()),
            app_id: stream.map(|(_, f)| f.app_id),
            st_num: stream.map(|(_, f)| f.st_num),
            sq_num: stream.map(|(_, f)| f.sq_num),
            kind,
            message: message.into(),
            error,
        }));
    }

    fn start(&mut self, source: Source) {
        *self = Self {
            source: Some(source),
            running: true,
            next_id: self.next_id,
            ..Self::default()
        };
        self.event(None, "started", "Monitoring started", false);
    }

    fn age(&mut self, at: Instant) {
        for i in 0..self.streams.len() {
            self.age_stream(i, at);
        }
    }

    fn age_stream(&mut self, i: usize, at: Instant) {
        let s = &mut self.streams[i];
        s.age_ms = at.saturating_duration_since(s.last).as_millis() as u64;
        if s.health != Health::Expired && s.age_ms >= u64::from(s.frame.ttl_ms) {
            s.health = Health::Expired;
            self.stats.expired += 1;
            let (id, f) = (s.id, s.frame.clone());
            self.event(
                Some((id, &f)),
                "expired",
                format!("Time allowed to live expired ({} ms)", f.ttl_ms),
                true,
            );
        }
    }

    fn ingest(&mut self, frame: Frame, at: Instant) {
        self.stats.frames += 1;
        let pos = self.streams.iter().position(|s| {
            let f = &s.frame;
            f.app_id == frame.app_id
                && f.src == frame.src
                && f.dst == frame.dst
                && f.vlan.as_ref().map(|v| v.id) == frame.vlan.as_ref().map(|v| v.id)
                && f.go_cb_ref == frame.go_cb_ref
        });
        let Some(i) = pos else {
            if self.streams.len() == MAX_STREAMS {
                self.stats.over_capacity += 1;
                if self.stats.over_capacity == 1 {
                    self.event(
                        None,
                        "capacity",
                        "Stream limit reached. Ignoring new publishers.",
                        true,
                    );
                }
                return;
            }
            self.next_id += 1;
            let id = self.next_id;
            self.event(Some((id, &frame)), "discovered", "Stream discovered", false);
            self.streams.push(Stream {
                id,
                frame: Arc::new(frame),
                observed: receipt(at),
                age_ms: 0,
                health: Health::Healthy,
                frames: 1,
                gaps: 0,
                paused: false,
                last: at,
            });
            return;
        };
        self.age_stream(i, at);
        let previous = self.streams[i].frame.clone();
        let key = Some((self.streams[i].id, &frame));
        self.streams[i].frames += 1;
        let changed = previous.st_num != frame.st_num;
        let delta = if changed {
            frame.st_num.wrapping_sub(previous.st_num)
        } else {
            frame.sq_num.wrapping_sub(previous.sq_num)
        };
        // Duplicate and reordered packets cannot roll back values or refresh
        // a live deadline. Rebase after expiry or a configuration change.
        if previous.conf_rev == frame.conf_rev {
            if delta == 0 {
                self.stats.duplicates += 1;
                self.event(key, "duplicate", "Duplicate stNum and sqNum", true);
                return;
            }
            if delta > u32::MAX / 2 && self.streams[i].health != Health::Expired {
                self.stats.out_of_order += 1;
                self.event(key, "out_of_order", "Out-of-order frame ignored", true);
                return;
            }
        }
        if self.streams[i].health == Health::Expired {
            self.stats.recoveries += 1;
            self.event(key, "recovered", "Stream recovered", false);
        }
        if frame.conf_rev != previous.conf_rev {
            self.stats.configuration_changes += 1;
            self.event(
                key,
                "configuration",
                format!(
                    "confRev changed from {} to {}",
                    previous.conf_rev, frame.conf_rev
                ),
                true,
            );
        }
        if changed {
            self.stats.state_changes += 1;
            self.event(
                key,
                "state",
                format!("State changed from {} to {}", previous.st_num, frame.st_num),
                false,
            );
        }
        // sqNum resets to zero only on a state change. Both counters roll over to one.
        let (name, expected, actual) = if changed {
            (
                "stNum",
                previous.st_num.wrapping_add(1).max(1),
                frame.st_num,
            )
        } else {
            (
                "sqNum",
                previous.sq_num.wrapping_add(1).max(1),
                frame.sq_num,
            )
        };
        let gap = actual != expected || (changed && frame.sq_num != 0);
        if gap {
            self.stats.gaps += 1;
            self.streams[i].gaps += 1;
            let message = if actual != expected {
                format!("{name} discontinuity, expected {expected}, received {actual}")
            } else {
                format!("New state first observed at sqNum {}", frame.sq_num)
            };
            self.event(key, "gap", message, true);
        }
        let s = &mut self.streams[i];
        s.health = if gap { Health::Gap } else { Health::Healthy };
        s.last = at;
        s.observed = receipt(at);
        s.age_ms = 0;
        s.frame = Arc::new(frame);
    }

    pub fn export_csv(&self, path: &Path) -> Result<(), String> {
        let source = match &self.source {
            Some(Source::Live(interface)) => format!("live/{interface}"),
            Some(Source::Lab) => "lab".into(),
            None => "none".into(),
        };
        write_csv(path, |w| {
            w.write_record([
                "source",
                "observed",
                "stream_id",
                "go_cb_ref",
                "app_id",
                "st_num",
                "sq_num",
                "event",
                "message",
                "error",
            ])
            .map_err(|e| e.to_string())?;
            for e in &self.events {
                w.write_record([
                    source.clone(),
                    safe_cell(&e.observed),
                    e.stream_id.map(|v| v.to_string()).unwrap_or_default(),
                    safe_cell(e.go_cb_ref.as_deref().unwrap_or_default()),
                    e.app_id.map(|v| format!("0x{v:04X}")).unwrap_or_default(),
                    e.st_num.map(|v| v.to_string()).unwrap_or_default(),
                    e.sq_num.map(|v| v.to_string()).unwrap_or_default(),
                    e.kind.to_owned(),
                    safe_cell(&e.message),
                    e.error.to_string(),
                ])
                .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }
}

impl Stream {
    pub fn device_time(&self) -> String {
        use time::{OffsetDateTime, format_description::well_known::Rfc3339};
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.frame.timestamp_ms) * 1_000_000)
            .ok()
            .and_then(|t| t.format(&Rfc3339).ok())
            .unwrap_or_else(|| format!("{} ms", self.frame.timestamp_ms))
    }
}

#[cfg(test)]
mod tests;
