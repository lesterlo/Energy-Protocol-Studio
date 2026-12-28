use serde::Serialize;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    pub blocks: Vec<String>,
    pub inspected: Option<Block>,
    pub inspection_id: u64,
    pub active: Option<String>,
    /// Verified at enable. A subsequent inspection is a separate snapshot.
    pub active_block: Option<Block>,
    pub state: String,
    pub warning: Option<String>,
    pub dropped: u64,
    pub event_count: usize,
}

impl Snapshot {
    pub(crate) fn invalidate(&mut self) {
        self.inspection_id += 1;
        self.inspected = None;
    }
}

pub use iec61850::reports::Block;

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub id: u64,
    pub profile_id: String,
    pub reference: String,
    pub rpt_id: String,
    pub received: String,
    pub timestamp_ms: Option<u64>,
    pub sequence: Option<u16>,
    pub dataset: Option<String>,
    pub conf_rev: Option<u32>,
    pub overflow: Option<bool>,
    pub entry_id: Option<String>,
    pub sub_sequence: Option<u16>,
    pub more_segments: Option<bool>,
    pub warning: Option<String>,
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Member {
    pub index: usize,
    pub name: Option<String>,
    pub value: String,
    pub reason: Option<String>,
    pub data_ref: Option<String>,
}

use iec61850::reports::{Deliveries, Report};
use std::{collections::VecDeque, path::Path};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Default)]
pub(crate) struct History {
    pub events: VecDeque<Event>,
    next_id: u64,
    members: usize,
    stale: bool,
}

impl History {
    pub fn new_subscription(&mut self) {
        self.stale = false;
    }

    pub fn append(
        &mut self,
        block: &Block,
        profile: &str,
        batch: Deliveries,
        snapshot: &mut Snapshot,
    ) {
        snapshot.dropped += batch.dropped;
        for report in batch.reports {
            self.next_id += 1;
            let event = self.decode(block, profile, report);
            self.members += event.members.len();
            self.events.push_back(event);
            // Both dimensions are bounded. Each member has at most 2048
            // bytes of value plus a directory name and a data reference.
            while self.events.len() > 512 || self.members > 4096 {
                self.members -= self.events.pop_front().unwrap().members.len();
                snapshot.dropped += 1;
            }
        }
        snapshot.event_count = self.events.len();
    }

    fn decode(&mut self, block: &Block, profile: &str, r: Report) -> Event {
        let has = |flag| r.fields & flag != 0;
        let dataset = has(8).then_some(r.dataset);
        let conf_rev = has(128).then_some(r.conf_rev);
        self.stale |= dataset.as_ref().is_some_and(|d| d != &block.dataset)
            || conf_rev.is_some_and(|rev| rev != block.conf_rev)
            || r.size as usize != block.members.len()
            || (has(16)
                && r.members.iter().any(|m| {
                    block
                        .members
                        .get(m.index as usize)
                        .is_none_or(|expected| !matches_member(expected, &m.data_ref))
                }));
        let mut warnings = Vec::new();
        if self.stale {
            warnings.push("Dataset changed. Stop and inspect again to restore names");
        } else if dataset.is_none() || conf_rev.is_none() {
            warnings.push("Missing dataset or revision. Names suppressed");
        }
        let named = warnings.is_empty();
        if has(256) {
            warnings.push("Incomplete report. Segment displayed separately");
        }
        let members = r
            .members
            .into_iter()
            .map(|m| Member {
                index: m.index as usize,
                name: named
                    .then(|| block.members.get(m.index as usize).cloned())
                    .flatten(),
                data_ref: has(16).then_some(m.data_ref),
                reason: has(4).then(|| reason(m.reason)),
                value: m.value,
            })
            .collect();
        let received =
            OffsetDateTime::from_unix_timestamp_nanos(i128::from(r.received_ms) * 1_000_000)
                .ok()
                .and_then(|time| time.format(&Rfc3339).ok())
                .unwrap_or_else(|| r.received_ms.to_string());
        Event {
            id: self.next_id,
            profile_id: profile.into(),
            reference: block.reference.clone(),
            rpt_id: block.rpt_id.clone(),
            received,
            timestamp_ms: has(2).then_some(r.timestamp_ms),
            sequence: has(1).then_some(r.sequence),
            dataset,
            conf_rev,
            overflow: has(32).then_some(r.overflow),
            entry_id: has(64).then_some(r.entry_id),
            sub_sequence: has(256).then_some(r.sub_sequence),
            more_segments: has(256).then_some(r.more_segments),
            warning: (!warnings.is_empty()).then(|| warnings.join(". ")),
            members,
        }
    }
}

fn matches_member(expected: &str, data_ref: &str) -> bool {
    // The live directory uses LD/LN.DO.da[FC]. DataRef is LD/LN$FC$DO$da.
    let Some((node, rest)) = data_ref.split_once('$') else {
        return false;
    };
    let Some((fc, path)) = rest.split_once('$') else {
        return false;
    };
    expected == format!("{node}.{}[{fc}]", path.replace('$', "."))
}

fn reason(mask: u32) -> String {
    if mask == 0 || mask > 31 {
        return format!("Unknown ({mask})");
    }
    [
        "Data change",
        "Quality change",
        "Data update",
        "Integrity",
        "GI",
    ]
    .into_iter()
    .enumerate()
    .filter_map(|(i, reason)| (mask & (1 << i) != 0).then_some(reason))
    .collect::<Vec<_>>()
    .join(", ")
}

fn cell<T: ToString>(value: Option<T>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

pub fn export_csv(path: &Path, events: &[Event]) -> Result<(), String> {
    crate::sample::write_csv(path, |writer| {
        writer
            .write_record([
                "event_id",
                "profile_id",
                "reference",
                "rpt_id",
                "received",
                "timestamp_ms",
                "sequence",
                "dataset",
                "conf_rev",
                "overflow",
                "entry_id",
                "sub_sequence",
                "more_segments",
                "warning",
                "index",
                "name",
                "data_ref",
                "reason",
                "value",
            ])
            .map_err(|e| e.to_string())?;
        for e in events {
            for m in &e.members {
                let row = [
                    e.id.to_string(),
                    e.profile_id.clone(),
                    e.reference.clone(),
                    e.rpt_id.clone(),
                    e.received.clone(),
                    cell(e.timestamp_ms),
                    cell(e.sequence),
                    cell(e.dataset.as_ref()),
                    cell(e.conf_rev),
                    cell(e.overflow),
                    cell(e.entry_id.as_ref()),
                    cell(e.sub_sequence),
                    cell(e.more_segments),
                    cell(e.warning.as_ref()),
                    m.index.to_string(),
                    cell(m.name.as_ref()),
                    cell(m.data_ref.as_ref()),
                    cell(m.reason.as_ref()),
                    m.value.clone(),
                ];
                writer
                    .write_record(row.iter().map(|value| crate::sample::safe_cell(value)))
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iec61850::reports::Inclusion;

    fn block() -> Block {
        Block {
            reference: "SyntheticLD0/GGIO1.BR.Buffered01".into(),
            buffered: true,
            rpt_id: "Buffered".into(),
            dataset: "SyntheticLD0/GGIO1$Events".into(),
            conf_rev: 1,
            entry_id: None,
            entry_time_ms: None,
            enabled: true,
            reserved: None,
            resv_tms: Some(30),
            owner: Some("127.0.0.1".into()),
            triggers: 1,
            options: 255,
            buf_ms: 0,
            integrity_ms: 0,
            members: vec![
                "SyntheticLD0/GGIO1.Values.mag[MX]".into(),
                "SyntheticLD0/GGIO1.Values.flag[MX]".into(),
            ],
            unavailable: None,
        }
    }

    fn report() -> Report {
        Report {
            received_ms: 1000,
            fields: 255,
            timestamp_ms: 0,
            sequence: 0,
            dataset: "SyntheticLD0/GGIO1$Events".into(),
            conf_rev: 1,
            overflow: false,
            entry_id: "0000000000000000".into(),
            sub_sequence: 0,
            more_segments: false,
            size: 2,
            members: vec![Inclusion {
                index: 1,
                value: "false".into(),
                reason: 0,
                data_ref: "SyntheticLD0/GGIO1$MX$Values$flag".into(),
            }],
        }
    }

    #[test]
    fn optional_fields_and_segments_are_explicit() {
        let mut history = History::default();
        let b = block();
        let bare = history.decode(
            &b,
            "p",
            Report {
                fields: 0,
                ..report()
            },
        );
        assert_eq!(bare.sequence, None);
        assert_eq!(bare.timestamp_ms, None);
        assert_eq!(bare.overflow, None);
        assert_eq!(bare.entry_id, None);
        assert_eq!(bare.more_segments, None);
        assert_eq!(bare.members[0].reason, None);
        assert_eq!(bare.members[0].data_ref, None);
        assert_eq!(bare.members[0].name, None);
        let segment = history.decode(
            &b,
            "p",
            Report {
                fields: 511,
                ..report()
            },
        );
        assert_eq!(segment.sequence, Some(0));
        assert_eq!(segment.timestamp_ms, Some(0));
        assert_eq!(segment.overflow, Some(false));
        assert_eq!(segment.sub_sequence, Some(0));
        assert_eq!(segment.more_segments, Some(false));
        assert!(segment.warning.unwrap().contains("Incomplete"));
        assert_eq!(segment.members.len(), 1);
        assert_eq!(segment.members[0].name.as_ref(), Some(&b.members[1]));
        assert_eq!(segment.members[0].reason.as_deref(), Some("Unknown (0)"));
    }

    #[test]
    fn changed_directory_suppresses_names_until_revalidated() {
        let b = block();
        let mut wrong_member = report();
        wrong_member.members[0].data_ref = "SyntheticLD0/GGIO1$MX$Values$mag".into();
        for invalid in [
            wrong_member,
            Report {
                conf_rev: 2,
                ..report()
            },
            Report {
                size: 3,
                ..report()
            },
            Report {
                dataset: "Other".into(),
                ..report()
            },
        ] {
            let mut history = History::default();
            for r in [invalid, report()] {
                let e = history.decode(&b, "p", r);
                assert!(e.warning.unwrap().contains("changed"));
                assert!(e.members[0].name.is_none());
                assert_eq!(e.members[0].value, "false");
            }
            history.new_subscription();
            assert!(history.decode(&b, "p", report()).members[0].name.is_some());
        }
    }

    #[test]
    fn local_drops_are_separate_from_server_overflow() {
        let b = block();
        let mut history = History::default();
        let mut snapshot = Snapshot::default();
        history.append(
            &b,
            "p",
            Deliveries {
                reports: (0..515)
                    .map(|_| Report {
                        overflow: true,
                        ..report()
                    })
                    .collect(),
                dropped: 1,
            },
            &mut snapshot,
        );
        assert_eq!(snapshot.event_count, 512);
        assert_eq!(snapshot.dropped, 4);
        assert_eq!(history.events.front().unwrap().id, 4);
        assert_eq!(history.events.back().unwrap().overflow, Some(true));
        let mut large = b;
        large.members.resize(512, String::new());
        history.append(
            &large,
            "p",
            Deliveries {
                reports: (0..9)
                    .map(|_| Report {
                        size: 512,
                        fields: 0,
                        members: (0..512)
                            .map(|index| Inclusion {
                                index,
                                value: "false".into(),
                                data_ref: String::new(),
                                reason: 0,
                            })
                            .collect(),
                        ..report()
                    })
                    .collect(),
                dropped: 0,
            },
            &mut snapshot,
        );
        assert_eq!(history.members, 4096);
        assert_eq!(snapshot.event_count, 8);
        assert_eq!(snapshot.dropped, 517);
    }
}
