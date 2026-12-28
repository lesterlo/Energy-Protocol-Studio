use super::*;
use crate::sample::{safe_cell, write_csv};
use serde::Serialize;
use std::{collections::HashMap, path::Path};

#[derive(Default, Serialize)]
struct Row {
    source: &'static str,
    row: &'static str,
    session: u64,
    frame: u64,
    pcap_record: String,
    timestamp: String,
    timestamp_ns: u64,
    stream: Option<u64>,
    source_mac: String,
    destination_mac: String,
    vlan: Option<u16>,
    frame_id: String,
    fcs: String,
    cycle: Option<u16>,
    data_status: Option<u8>,
    transfer_status: Option<u8>,
    layout: String,
    slot: Option<u16>,
    name: String,
    unit: String,
    value: Option<f64>,
    quality: String,
    quality_code: Option<u8>,
    iops: Option<u8>,
    iocs: Option<u8>,
    iops_good: Option<bool>,
    iocs_good: Option<bool>,
    byte_start: Option<usize>,
    byte_end_exclusive: Option<usize>,
    quality_byte: Option<usize>,
    iops_byte: Option<usize>,
    iocs_byte: Option<usize>,
    reason: String,
    dropped: u64,
    malformed: u64,
    expired_frames: u64,
    expired_samples: u64,
    expired_events: u64,
}

impl Snapshot {
    /// The pinned frame is included once at its original chronological position.
    fn evidence(&self) -> Vec<&Frame> {
        let mut rows = Vec::with_capacity(self.frames.len() + 1);
        if let Some(p) = self.pinned.as_deref()
            && !self.frames.iter().any(|r| r.link == p.link)
        {
            rows.push(p);
        }
        rows.extend(self.frames.iter().map(Arc::as_ref));
        rows
    }

    pub fn export_pcap(&self, path: &Path) -> Result<(), String> {
        pcap::write(
            path,
            self.fcs,
            self.evidence(),
            pcap::Destination::ConfirmedExport,
        )
    }

    /// Include one row per frame even when all streams are unconfigured.
    /// Raw frame rows and sample rows share the same 1-based PCAP index.
    pub fn export_csv(&self, path: &Path) -> Result<(), String> {
        let evidence = self.evidence();
        let index: HashMap<_, _> = evidence
            .iter()
            .enumerate()
            .map(|(i, &f)| (f.link, (i + 1, f)))
            .collect();
        let streams: HashMap<_, _> = self.streams.iter().map(|s| (s.id, s)).collect();
        let row = |link: Link, time_ns: u64, id: Option<u64>| {
            let entry = index.get(&link);
            let f = entry.map(|(_, f)| *f);
            let apdu = f.and_then(|f| f.apdu);
            let stream = id.and_then(|id| streams.get(&id));
            let key = stream
                .map(|s| &s.key)
                .or_else(|| f.and_then(|f| f.key.as_ref()));
            let layout = match stream.map(|s| &s.layout) {
                Some(Layout::Demo) => "Demo meter input".into(),
                Some(Layout::DemoReturn) => "Demo meter IOCS".into(),
                Some(Layout::Manual(m)) => format!("Manual {:?}", m.direction),
                _ => "Raw".into(),
            };
            Row {
                source: match self.source {
                    Some(Source::Lab) => "Synthetic lab",
                    Some(Source::Replay(_)) => "Replay",
                    None => "Idle",
                },
                row: "frame",
                session: link.session,
                frame: link.number,
                pcap_record: entry.map_or_else(|| "expired".into(), |(i, _)| i.to_string()),
                timestamp: timestamp(time_ns),
                timestamp_ns: time_ns,
                stream: id,
                source_mac: key.map(|k| k.src.clone()).unwrap_or_default(),
                destination_mac: key.map(|k| k.dst.clone()).unwrap_or_default(),
                vlan: key.and_then(|k| k.vlan),
                frame_id: key
                    .map(|k| format!("0x{:04X}", k.frame_id))
                    .unwrap_or_default(),
                fcs: format!("{:?}", self.fcs),
                cycle: apdu.map(|a| a.cycle),
                data_status: apdu.map(|a| a.data_status),
                transfer_status: apdu.map(|a| a.transfer_status),
                layout,
                reason: f.and_then(|r| r.reason.clone()).unwrap_or_default(),
                dropped: self.stats.dropped,
                malformed: self.stats.malformed,
                expired_frames: self.stats.expired_frames,
                expired_samples: self.stats.expired_samples,
                expired_events: self.stats.expired_events,
                ..Row::default()
            }
        };
        write_csv(path, |writer| {
            for f in evidence {
                writer
                    .serialize(row(f.link, f.time_ns, f.stream_id))
                    .map_err(|e| e.to_string())?;
            }
            for r in &self.samples {
                let w = streams
                    .get(&r.stream_id)
                    .and_then(|s| s.watch.get(r.point))
                    .ok_or("Missing point metadata")?;
                let s = &r.sample;
                writer
                    .serialize(Row {
                        row: "sample",
                        slot: w.slot,
                        name: safe_cell(&w.name),
                        unit: safe_cell(&w.unit),
                        value: s.value,
                        quality: format!("{:?}", s.quality),
                        quality_code: s.code,
                        iops: s.iops,
                        iocs: s.iocs,
                        iops_good: s.iops_good,
                        iocs_good: s.iocs_good,
                        byte_start: Some(s.bytes.start),
                        byte_end_exclusive: Some(s.bytes.end),
                        quality_byte: s.quality_byte,
                        iops_byte: s.iops_byte,
                        iocs_byte: s.iocs_byte,
                        ..row(s.link, s.time_ns, Some(r.stream_id))
                    })
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }
}
