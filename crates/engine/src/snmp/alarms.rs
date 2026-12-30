//! In-memory alarm state. The protocol response has already been handled by
//! the listener. Local acknowledgments never send a packet or clear an alarm.
mod profile;
#[cfg(test)]
mod tests;

use super::{
    Value, VarBind,
    listener::{Notice, Reply},
};
pub use profile::{Severity, Snapshot};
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
        if record.notice.oid.arcs() == profile::METER_ALARM {
            match profile::decode(record.notice.bindings.get(2..).unwrap_or_default()) {
                Ok(alarm) => {
                    record.outcome = self.apply(&alarm, &mut record);
                    record.alarm = Some(alarm);
                }
                Err(reason) => record.outcome = Outcome::Invalid(reason),
            }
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
        let same = |o: &Occurrence| o.source == source && o.latest.id == alarm.id;
        let position = self.active.iter().position(same);
        let previous = position
            .map(|i| &self.active[i])
            .or_else(|| self.retired.iter().find(|o| same(o)));
        let gap = if let Some(item) = previous {
            let last = &item.latest;
            if last.code != alarm.code || last.resource != alarm.resource {
                return Outcome::Conflict;
            }
            record.occurrence = Some(item.number);
            record.acknowledged = Some(item.acknowledged);
            if last == alarm {
                return Outcome::Duplicate;
            }
            if alarm.sequence == last.sequence {
                return Outcome::Conflict;
            }
            if alarm.sequence < last.sequence || last.cleared {
                return Outcome::Late;
            }
            let gap = alarm.sequence - last.sequence > 1;
            if alarm.cleared && !gap && alarm.severity != last.severity {
                return Outcome::Conflict;
            }
            gap
        } else {
            if !alarm.cleared && self.active.len() >= MAX_ACTIVE {
                self.counters.overloaded += 1;
                return Outcome::Overload;
            }
            alarm.sequence != 1 || alarm.cleared
        };
        record.gap = gap;
        self.counters.gaps += u64::from(gap);
        let item = if let Some(mut item) = position.and_then(|i| self.active.remove(i)) {
            item.count += 1;
            item.latest = alarm.clone();
            item.reply = record.notice.reply;
            item
        } else {
            Occurrence {
                number: record.number,
                source,
                first: alarm.timestamp.clone(),
                latest: alarm.clone(),
                reply: record.notice.reply,
                count: 1,
                acknowledged: false,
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
