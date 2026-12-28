//! Local PROFINET analysis. A cyclic packet does not identify a meter or
//! negotiate its layout. The caller must select a layout for each stream.
mod decode;
mod demo;
mod export;
mod manual;
pub use decode::*;
pub use manual::*;

mod lab;
mod pcap;
mod worker;

pub use lab::{Fault, lab_scenario};
pub use pcap::write_lab_pcap;
pub use worker::{Command, Monitor};

use std::{collections::VecDeque, path::PathBuf, sync::Arc};

const MAX_STREAMS: usize = 256;
const MAX_FRAMES: usize = 256;
const MAX_SAMPLES: usize = 10_000;
const MAX_EVENTS: usize = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Lab,
    Replay(PathBuf),
}

#[derive(Clone, Debug, Default)]
pub struct Statistics {
    pub frames: u64,
    pub malformed: u64,
    pub gaps: u64,
    pub duplicates: u64,
    pub reordered: u64,
    pub wraps: u64,
    pub dropped: u64,
    pub expired_frames: u64,
    pub expired_samples: u64,
    pub expired_events: u64,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub time_ns: u64,
    pub link: Option<Link>,
    pub message: String,
    pub error: bool,
}

#[derive(Clone, Debug)]
pub struct Watch {
    pub name: String,
    pub unit: String,
    pub slot: Option<u16>,
    pub latest: Sample,
    pub good: Option<Sample>,
    pub stale: bool,
}

#[derive(Debug)]
pub struct Record {
    pub stream_id: u64,
    pub point: usize,
    pub sample: Sample,
}

#[derive(Clone, Debug)]
pub struct Stream {
    pub id: u64,
    pub key: Key,
    pub layout: Layout,
    pub frames: u64,
    pub age_ns: u64,
    pub interval_ns: Option<u64>,
    pub stale: bool,
    pub gaps: u64,
    pub duplicates: u64,
    pub reordered: u64,
    pub wraps: u64,
    pub watch: Vec<Watch>,
    pub last: Link,
    malformed: u64,
    seen_ns: u64,
    accepted: Option<(u64, u16)>,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub session: u64,
    pub source: Option<Source>,
    pub running: bool,
    pub paused: bool,
    pub eof: bool,
    pub fault: Fault,
    pub fcs: Fcs,
    pub now_ns: u64,
    pub streams: Vec<Stream>,
    pub frames: VecDeque<Arc<Frame>>,
    pub pinned: Option<Arc<Frame>>,
    pub events: VecDeque<Arc<Event>>,
    pub stats: Statistics,
    pub samples: VecDeque<Arc<Record>>,
    next_stream: u64,
}

pub fn timestamp(ns: u64) -> String {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    OffsetDateTime::from_unix_timestamp_nanos(ns.into())
        .map(|t| t.format(&Rfc3339).unwrap_or_default())
        .unwrap_or_default()
}

impl Layout {
    fn points(&self) -> usize {
        match self {
            Self::Demo => demo::COUNT,
            Self::Manual(m) => m.points.len(),
            Self::Raw | Self::DemoReturn => 0,
        }
    }

    pub fn period_ns(&self) -> Option<u64> {
        match self {
            Self::Raw => None,
            Self::Manual(m) => m.period_ms.map(|ms| u64::from(ms) * 1_000_000),
            Self::Demo | Self::DemoReturn => Some(lab::PERIOD_NS),
        }
    }
}

impl Stream {
    fn new(id: u64, key: Key, layout: Layout, last: Link) -> Self {
        Self {
            id,
            key,
            layout,
            frames: 0,
            age_ns: 0,
            interval_ns: None,
            stale: false,
            gaps: 0,
            duplicates: 0,
            reordered: 0,
            wraps: 0,
            watch: Vec::new(),
            last,
            malformed: 0,
            seen_ns: 0,
            accepted: None,
        }
    }

    fn age(&mut self, now: u64) {
        self.age_ns = now.saturating_sub(self.seen_ns);
        let period = self.layout.period_ns();
        for w in &mut self.watch {
            w.stale = period.is_some_and(|p| {
                w.good
                    .as_ref()
                    .is_some_and(|s| now.saturating_sub(s.time_ns) >= 3 * p)
            });
        }
        self.stale = self.layout.period_ns().is_some_and(|period| {
            self.accepted
                .is_none_or(|(ns, _)| now.saturating_sub(ns) >= 3 * period)
        });
    }

    /// Track the most recent usable cycle independently from raw traffic.
    /// Ignore repeats and old packets. Half a counter range is ambiguous.
    fn accept(&mut self, f: &Frame, stats: &mut Statistics) -> (bool, Option<&'static str>) {
        self.last = f.link;
        self.frames += 1;
        if self.frames > 1 {
            self.interval_ns = f.time_ns.checked_sub(self.seen_ns)
        }
        self.seen_ns = self.seen_ns.max(f.time_ns);
        let Some(apdu) = f.apdu else {
            return (false, None);
        };
        let next = (f.time_ns, apdu.cycle);
        let (Some((ns, prev)), Some(period)) = (self.accepted, self.layout.period_ns()) else {
            self.accepted = Some(next);
            return (true, None);
        };
        let delta = apdu.cycle.wrapping_sub(prev);
        let step = (period / 31_250) as u16;
        let mut note = None;
        if f.time_ns.saturating_sub(ns) >= 1_024_000_000 || delta == 0x8000 {
            note = Some("Cycle baseline reset after ambiguous interval");
        } else if delta == 0 {
            self.duplicates += 1;
            stats.duplicates += 1;
            return (false, Some("Duplicate cycle"));
        } else if delta > 0x8000 {
            self.reordered += 1;
            stats.reordered += 1;
            return (false, Some("Out-of-order cycle ignored"));
        } else if !delta.is_multiple_of(step) {
            note = Some("Cycle baseline reset after unexpected step");
        } else {
            if apdu.cycle < prev {
                self.wraps += 1;
                stats.wraps += 1;
            }
            if delta > step {
                self.gaps += 1;
                stats.gaps += 1;
                note = Some("Counter gap, possible skipped cycles");
            }
        }
        self.accepted = Some(next);
        (true, note)
    }
}

impl Snapshot {
    pub fn frame(&self, link: Link) -> Option<&Frame> {
        self.pinned
            .iter()
            .chain(&self.frames)
            .find(|f| f.link == link)
            .map(Arc::as_ref)
    }

    fn event(&mut self, link: Option<Link>, message: impl Into<String>, error: bool) {
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
            self.stats.expired_events += 1;
        }
        self.events.push_back(Arc::new(Event {
            time_ns: self.now_ns,
            link,
            message: message.into(),
            error,
        }));
    }

    fn clear(&mut self) {
        *self = Self {
            session: self.session + 1,
            next_stream: self.next_stream,
            ..Self::default()
        };
    }

    fn start(&mut self, source: Source, fcs: Fcs, ns: u64) {
        self.clear();
        self.source = Some(source);
        self.fcs = fcs;
        self.now_ns = ns;
        self.running = true;
        self.event(None, "Local session started", false);
    }

    fn age(&mut self, ns: u64) {
        self.now_ns = self.now_ns.max(ns);
        for i in 0..self.streams.len() {
            let s = &mut self.streams[i];
            let stale = s.stale;
            s.age(self.now_ns);
            if !stale && s.stale {
                let id = s.id;
                self.event(None, format!("Stream {id} stale"), true);
            }
        }
    }

    fn ingest(&mut self, time_ns: u64, raw: Vec<u8>) {
        self.age(time_ns);
        self.stats.frames += 1;
        let link = Link {
            session: self.session,
            number: self.stats.frames,
        };
        let mut frame = Frame::parse(link, time_ns, raw);
        if frame.kind == "Malformed" {
            self.stats.malformed += 1;
            self.event(Some(link), "Malformed Ethernet header", true);
        }
        if time_ns < self.now_ns {
            frame.reason = Some("Backward PCAP timestamp, excluded from watch".into());
            self.event(
                Some(link),
                "Backward PCAP timestamp, excluded from watch",
                true,
            );
        } else if let Some(key) = frame.key.clone() {
            let existing = self.streams.iter().position(|s| s.key == key);
            if existing.is_some() || self.streams.len() < MAX_STREAMS {
                let i = existing.unwrap_or_else(|| {
                    self.next_stream += 1;
                    let layout = match self.source {
                        Some(Source::Lab) if key.frame_id == 0xc000 => Layout::Demo,
                        Some(Source::Lab) => Layout::DemoReturn,
                        _ => Layout::Raw,
                    };
                    self.streams
                        .push(Stream::new(self.next_stream, key, layout, link));
                    self.streams.len() - 1
                });
                frame.stream_id = Some(self.streams[i].id);
                self.analyze(i, &mut frame);
            } else {
                self.stats.dropped += 1;
                frame.reason = Some("Stream capacity reached".into());
                if self.stats.dropped == 1 {
                    self.event(Some(link), "Stream capacity reached", true)
                }
            }
        }
        if self.frames.len() == MAX_FRAMES {
            self.frames.pop_front();
            self.stats.expired_frames += 1;
        }
        self.frames.push_back(Arc::new(frame));
    }

    fn analyze(&mut self, i: usize, f: &mut Frame) {
        let stream = &mut self.streams[i];
        let values = f.decode(&stream.layout, self.fcs);
        let stale = stream.stale;
        let (accepted, note) = stream.accept(f, &mut self.stats);
        stream.age(f.time_ns);
        let id = stream.id;
        if !accepted && stream.layout != Layout::Raw && f.apdu.is_none() {
            self.stats.malformed += 1;
            stream.malformed += 1;
            self.event(Some(f.link), f.reason.clone().unwrap_or_default(), true);
            return;
        }
        let recovered = stale && !stream.stale;
        let previous = stream
            .watch
            .iter()
            .filter(|w| w.latest.quality != Quality::Good)
            .count();
        if accepted {
            for (point, v) in values.into_iter().enumerate() {
                if point == stream.watch.len() {
                    stream.watch.push(Watch {
                        name: v.name,
                        unit: v.unit,
                        slot: v.slot,
                        latest: v.sample.clone(),
                        good: None,
                        stale: false,
                    });
                }
                let w = &mut stream.watch[point];
                if v.sample.quality == Quality::Good {
                    w.good = Some(v.sample.clone());
                    w.stale = false;
                }
                w.latest = v.sample.clone();
                if self.samples.len() == MAX_SAMPLES {
                    self.samples.pop_front();
                    self.stats.expired_samples += 1;
                }
                self.samples.push_back(Arc::new(Record {
                    stream_id: id,
                    point,
                    sample: v.sample,
                }));
            }
        }
        let bad = stream
            .watch
            .iter()
            .filter(|w| w.latest.quality != Quality::Good)
            .count();
        if let Some(note) = note {
            self.event(Some(f.link), note, true)
        }
        if recovered {
            self.event(Some(f.link), format!("Stream {id} recovered"), false)
        }
        if bad != previous {
            self.event(
                Some(f.link),
                format!("Stream {id} has {bad} invalid or unknown points"),
                bad > 0,
            )
        }
    }

    fn map(&mut self, id: u64, layout: Layout) -> Result<(), String> {
        if !matches!(self.source, Some(Source::Replay(_))) {
            return Err("Select a replay stream".into());
        }
        let i = self
            .streams
            .iter()
            .position(|s| s.id == id)
            .ok_or("Stream expired")?;
        let stream = &self.streams[i];
        if !(0xc000..=0xfbff).contains(&stream.key.frame_id) {
            return Err("Select RT_CLASS_1 cyclic traffic".into());
        }
        if layout != Layout::Raw && self.fcs == Fcs::Unknown {
            return Err("Choose the FCS convention before starting replay".into());
        }
        if let Layout::Manual(m) = &layout {
            m.validate()?;
        }
        if layout == stream.layout {
            return Ok(());
        }
        let others: usize = self
            .streams
            .iter()
            .filter(|s| s.id != id)
            .map(|s| s.layout.points())
            .sum();
        if layout.points() + others > 256 {
            return Err("Limit of 256 watch points across streams".into());
        }
        let (frames, seen, interval) = (stream.frames, stream.seen_ns, stream.interval_ns);
        self.stats.malformed -= stream.malformed;
        self.stats.gaps -= stream.gaps;
        self.stats.wraps -= stream.wraps;
        self.stats.reordered -= stream.reordered;
        self.stats.duplicates -= stream.duplicates;
        self.streams[i] = Stream::new(id, stream.key.clone(), layout, stream.last);
        self.samples.retain(|s| s.stream_id != id);
        // Reinterpret the retained window, including the pinned copy. Replace
        // matching rows in place so a snapshot taken earlier stays immutable.
        let mut rows = std::mem::take(&mut self.frames);
        let pin = self.pinned.as_ref().map(|f| f.link);
        if let Some(p) = &mut self.pinned
            && p.stream_id == Some(id)
            && !rows.iter().any(|r| Some(r.link) == pin)
        {
            let _ = Arc::make_mut(p).decode(&self.streams[i].layout, self.fcs);
        }
        let now = self.now_ns;
        for row in &mut rows {
            if row.stream_id == Some(id) {
                // Rebuild the same timing transitions as a configured replay.
                self.now_ns = row.time_ns;
                let stream = &mut self.streams[i];
                if stream.frames > 0 && !stream.stale {
                    stream.age(row.time_ns);
                    if stream.stale {
                        self.event(None, format!("Stream {id} stale"), true);
                    }
                }
                self.analyze(i, Arc::make_mut(row));
                if Some(row.link) == pin {
                    self.pinned = Some(row.clone())
                }
            }
        }
        self.now_ns = now;
        self.frames = rows;
        self.streams[i].frames = frames;
        self.streams[i].seen_ns = seen;
        self.streams[i].interval_ns = interval;
        self.streams[i].age(self.now_ns);
        self.event(
            None,
            format!("Stream {id} layout changed, retained frames reprocessed"),
            false,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
