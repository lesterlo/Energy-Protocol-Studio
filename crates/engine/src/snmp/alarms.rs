//! In-memory alarm state. The protocol response has already been handled by
//! the listener. Local acknowledgments never send a packet or clear an alarm.
mod profile;
#[cfg(test)]
mod tests;

use super::{
    Value, VarBind,
    listener::{Notice, Reply},
    mib::{Catalog, Event},
};
pub use profile::{Revision, Severity, Snapshot};
use std::{collections::VecDeque, net::IpAddr};

pub const MAX_ACTIVE: usize = 256;
pub const MAX_HISTORY: usize = 1_000;
pub const HISTORY_BYTES: usize = 16 * 1024 * 1024;
const MAX_RETIRED: usize = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Raised,
    Updated,
    Cleared,
    Duplicate,
    Late,
    Conflict,
    Unknown,
    Test,
    Notification,
    Invalid(&'static str),
    Overload,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Raised => "Raised",
            Self::Updated => "Updated",
            Self::Cleared => "Cleared",
            Self::Duplicate => "Duplicate",
            Self::Late => "Late",
            Self::Conflict => "Conflict",
            Self::Unknown => "Unknown",
            Self::Test => "Test",
            Self::Notification => "Notification",
            Self::Invalid(_) => "Invalid",
            Self::Overload => "Active limit",
        }
    }
}

pub struct Record {
    pub number: u64,
    pub notice: Notice,
    pub alarm: Option<Snapshot>,
    pub outcome: Outcome,
    pub gap: bool,
    pub acknowledged: Option<bool>,
    occurrence: Option<u64>,
    retained: usize,
}

pub struct Occurrence {
    /// Stable local handle even after history eviction or a change of UDP port.
    pub number: u64,
    pub source: IpAddr,
    pub first: String,
    pub latest: Snapshot,
    pub reply: Reply,
    pub count: u64,
    pub acknowledged: bool,
    /// A matching agent start allows a new uptime epoch on the next sample.
    restart: bool,
}

#[derive(Default)]
pub struct Counters {
    pub received: u64,
    pub evicted: u64,
    pub gaps: u64,
    pub overloaded: u64,
    pub forgotten: u64,
    pub dropped: u64,
}

impl Counters {
    pub fn incomplete(&self) -> bool {
        self.dropped > 0 || self.gaps > 0 || self.overloaded > 0 || self.forgotten > 0
    }
}

#[derive(Default)]
pub struct Alarms {
    active: VecDeque<Occurrence>,
    retired: VecDeque<Occurrence>,
    history: VecDeque<Box<Record>>,
    retained: usize,
    pub counters: Counters,
}

impl Alarms {
    /// Most recent change first.
    pub fn active(&self) -> &VecDeque<Occurrence> {
        &self.active
    }

    pub fn history(&self) -> &VecDeque<Box<Record>> {
        &self.history
    }

    pub fn unacknowledged(&self) -> usize {
        self.active.iter().filter(|a| !a.acknowledged).count()
    }

    /// Counts in Severity::ALL order, including locally acknowledged alarms.
    pub fn severities(&self) -> [usize; 5] {
        let mut counts = [0; 5];
        for occurrence in &self.active {
            counts[occurrence.latest.severity as usize] += 1;
        }
        counts
    }

    pub fn acknowledge(&mut self, number: u64) -> bool {
        let Some(item) = self.active.iter_mut().find(|a| a.number == number) else {
            return false;
        };
        item.acknowledged = true;
        for record in &mut self.history {
            if record.occurrence == Some(number) {
                record.acknowledged = Some(true);
            }
        }
        true
    }

    pub fn receive(&mut self, notice: Notice) {
        self.receive_with_catalog(notice, &Catalog::default());
    }

    pub fn receive_with_catalog(&mut self, notice: Notice, catalog: &Catalog) {
        self.counters.received += 1;
        let mut record = Record {
            number: self.counters.received,
            notice,
            alarm: None,
            outcome: Outcome::Unknown,
            gap: false,
            acknowledged: None,
            occurrence: None,
            retained: 0,
        };
        // The listener checks both standard prefix bindings before admission.
        let fields = record.notice.bindings.get(2..).unwrap_or_default();
        if record.notice.oid.arcs() == profile::METER_ALARM {
            match profile::decode(fields) {
                Ok(alarm) => {
                    record.outcome = self.apply(&alarm, &mut record);
                    record.alarm = Some(alarm);
                }
                Err(reason) => record.outcome = Outcome::Invalid(reason),
            }
        } else {
            record.outcome = match catalog.event(&record.notice.oid, fields) {
                Err(reason) => Outcome::Invalid(reason),
                Ok(Event::Unknown) => Outcome::Unknown,
                Ok(Event::Notification) => Outcome::Notification,
                Ok(Event::Test) => Outcome::Test,
                Ok(Event::Started(metadata)) => {
                    let source = record.notice.source.ip().to_canonical();
                    for item in self.active.iter_mut().chain(&mut self.retired) {
                        if item.source == source
                            && matches!(&item.latest.revision,
                            Revision::Uptime { metadata: key, .. } if *key == metadata)
                        {
                            item.restart = true;
                        }
                    }
                    Outcome::Notification
                }
                Ok(Event::Quality { metadata, fresh }) => {
                    self.quality(metadata, fresh, &mut record)
                }
            };
        }
        record.retained = record.retained_bytes();
        if record.retained > HISTORY_BYTES {
            self.counters.evicted += 1;
            return;
        }
        while self.history.len() >= MAX_HISTORY || self.retained + record.retained > HISTORY_BYTES {
            let old = self
                .history
                .pop_back()
                .expect("history has an older record");
            self.retained -= old.retained;
            self.counters.evicted += 1;
        }
        self.retained += record.retained;
        self.history.push_front(Box::new(record));
    }

    fn apply(&mut self, alarm: &Snapshot, record: &mut Record) -> Outcome {
        let source = record.notice.source.ip().to_canonical();
        let Revision::Sequence { code, sequence } = alarm.revision else {
            unreachable!()
        };
        let same = |o: &Occurrence| {
            o.source == source
                && o.latest.id == alarm.id
                && matches!(o.latest.revision, Revision::Sequence { .. })
        };
        let position = self.active.iter().position(same);
        let previous = position
            .map(|i| &self.active[i])
            .or_else(|| self.retired.iter().find(|o| same(o)));
        let gap = if let Some(item) = previous {
            let last = &item.latest;
            let Revision::Sequence {
                code: previous_code,
                sequence: previous_sequence,
            } = last.revision
            else {
                unreachable!()
            };
            if previous_code != code || last.resource != alarm.resource {
                return Outcome::Conflict;
            }
            record.occurrence = Some(item.number);
            record.acknowledged = Some(item.acknowledged);
            if last == alarm {
                return Outcome::Duplicate;
            }
            if sequence == previous_sequence {
                return Outcome::Conflict;
            }
            if sequence < previous_sequence || last.cleared {
                return Outcome::Late;
            }
            let gap = sequence - previous_sequence > 1;
            if alarm.cleared && !gap && alarm.severity != last.severity {
                return Outcome::Conflict;
            }
            gap
        } else {
            sequence != 1 || alarm.cleared
        };
        self.transition(alarm, record, position, gap)
    }

    fn quality(&mut self, metadata: super::Oid, fresh: bool, record: &mut Record) -> Outcome {
        let Some(Value::TimeTicks(ticks)) = record.notice.bindings.first().map(|v| &v.value) else {
            return Outcome::Invalid("Missing agent uptime");
        };
        let ticks = *ticks;
        let source = record.notice.source.ip().to_canonical();
        let oid = record.notice.oid.clone();
        let same = |o: &Occurrence| {
            o.source == source
                && matches!(&o.latest.revision, Revision::Uptime { oid: key, .. } if key == &oid)
        };
        let position = self.active.iter().position(same);
        let previous = position
            .and_then(|i| self.active.get_mut(i))
            .or_else(|| self.retired.iter_mut().find(|item| same(item)));
        let mut alarm = Snapshot {
            revision: Revision::Uptime {
                oid,
                ticks,
                metadata,
            },
            id: record.number.to_string(),
            resource: "Data quality".into(),
            severity: Severity::Warning,
            cleared: fresh,
            timestamp: record.notice.time.clone(),
            message: if fresh {
                "Data fresh"
            } else {
                "Data unavailable"
            }
            .into(),
            measurement: None,
            threshold: None,
        };
        if let Some(item) = previous {
            let Revision::Uptime { ticks: last, .. } = item.latest.revision else {
                unreachable!()
            };
            // TimeTicks wraps after about 497 days. A backward sample alone
            // cannot distinguish a reboot from delayed delivery.
            let delta = ticks.wrapping_sub(last);
            let same_state = fresh == item.latest.cleared;
            let ignored = if !item.restart && delta > i32::MAX as u32 {
                Some(Outcome::Late)
            } else if !item.restart && delta == 0 && !same_state {
                Some(Outcome::Conflict)
            } else if same_state {
                Some(Outcome::Duplicate)
            } else {
                None
            };
            if position.is_some() || ignored.is_some() {
                alarm.id.clone_from(&item.latest.id);
            }
            if let Some(outcome) = ignored {
                if outcome == Outcome::Duplicate {
                    // A newer observation fences off delayed opposite states.
                    item.latest = alarm.clone();
                    item.reply = record.notice.reply;
                    item.restart = false;
                }
                record.occurrence = Some(item.number);
                record.acknowledged = Some(item.acknowledged);
                record.alarm = Some(alarm);
                return outcome;
            }
        }
        let outcome = self.transition(&alarm, record, position, false);
        record.alarm = Some(alarm);
        outcome
    }

    fn transition(
        &mut self,
        alarm: &Snapshot,
        record: &mut Record,
        position: Option<usize>,
        gap: bool,
    ) -> Outcome {
        if position.is_none() && !alarm.cleared && self.active.len() >= MAX_ACTIVE {
            self.counters.overloaded += 1;
            return Outcome::Overload;
        }
        record.gap = gap;
        self.counters.gaps += u64::from(gap);
        let item = if let Some(mut item) = position.and_then(|i| self.active.remove(i)) {
            item.count += 1;
            item.latest = alarm.clone();
            item.reply = record.notice.reply;
            item.restart = false;
            item
        } else {
            Occurrence {
                number: record.number,
                source: record.notice.source.ip().to_canonical(),
                first: alarm.timestamp.clone(),
                latest: alarm.clone(),
                reply: record.notice.reply,
                count: 1,
                acknowledged: false,
                restart: false,
            }
        };
        record.occurrence = Some(item.number);
        record.acknowledged = Some(item.acknowledged);
        if alarm.cleared {
            if self.retired.len() == MAX_RETIRED {
                self.retired.pop_back();
                self.counters.forgotten += 1;
            }
            self.retired.push_front(item);
            Outcome::Cleared
        } else {
            self.active.push_front(item);
            if position.is_some() {
                Outcome::Updated
            } else {
                Outcome::Raised
            }
        }
    }
}

impl Record {
    fn retained_bytes(&self) -> usize {
        // Charge for decoded storage *and* the wire buffer that Bytes can share.
        // Reserve space for the deque slot and allocator overhead. OIDs store
        // their first 16 arcs inline and grow geometrically when spilled.
        let oid_storage = |n: usize| {
            if n > 16 {
                n.next_power_of_two() * size_of::<u32>() + 32
            } else {
                0
            }
        };
        let mut total = size_of::<Self>()
            + 128
            + self.notice.time.capacity()
            + oid_storage(self.notice.oid.len())
            + self.notice.bindings.capacity() * size_of::<VarBind>();
        if let Some(s) = &self.alarm {
            if let Revision::Uptime { oid, metadata, .. } = &s.revision {
                total += oid_storage(oid.len()) + oid_storage(metadata.len());
            }
            total += s.id.capacity()
                + s.resource.capacity()
                + s.timestamp.capacity()
                + s.message.capacity()
                + 128;
        }
        for field in &self.notice.bindings {
            total += oid_storage(field.oid.len())
                + match &field.value {
                    Value::ObjectIdentifier(oid) => oid_storage(oid.len()),
                    Value::OctetString(b)
                    | Value::Opaque(b)
                    | Value::Nsap(b)
                    | Value::Unknown { data: b, .. } => b.len() + 32,
                    _ => 0,
                };
        }
        total.saturating_add(self.notice.bytes)
    }
}
