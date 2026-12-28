use super::{AccessPoint, Member, Snapshot};
use crate::goose::Frame;

impl AccessPoint {
    pub(super) fn members(&self, reference: &str) -> Result<&[Member], String> {
        let mut sets = self.datasets.iter().filter(|d| d.reference == reference);
        let set = sets.next().ok_or("Dataset missing in SCL")?;
        if sets.next().is_some() {
            return Err("Ambiguous dataset reference".into());
        }
        if !set.resolved {
            return Err("Unresolved FCDA members".into());
        }
        Ok(&set.members)
    }
}

impl Snapshot {
    /// Always match the exact frame being displayed. The stream's identity
    /// alone does not include the dataset, revision, count or GoID.
    pub fn mapping(&self, frame: &Frame) -> Result<&[Member], String> {
        if self.catalog.is_none() {
            return Err("No SCL loaded".into());
        }
        let point = self.access_point().ok_or("Select an SCL access point")?;
        if point.ambiguous {
            return Err("Ambiguous IED, access point or device".into());
        }
        let mut controls = point
            .goose
            .iter()
            .filter(|g| g.reference == frame.go_cb_ref);
        let control = controls.next().ok_or("No matching GOOSE control")?;
        if controls.next().is_some() {
            return Err("Ambiguous GOOSE control".into());
        }
        if let Some(reason) = &control.problem {
            return Err(reason.clone());
        }
        if control.dataset != frame.data_set {
            return Err(format!("Dataset mismatch. Expected {}", control.dataset));
        }
        if control.conf_rev != Some(frame.conf_rev) {
            return Err(format!(
                "confRev mismatch. Expected {}",
                control.conf_rev.unwrap_or_default()
            ));
        }
        let members = point.members(&frame.data_set)?;
        if members.len() != frame.values.len() {
            return Err(format!("Member count mismatch. Expected {}", members.len()));
        }
        if !control.go_id.is_empty() && control.go_id != frame.go_id {
            return Err(format!("GoID mismatch. Expected {}", control.go_id));
        }
        if let Some(t) = &control.transport {
            if t.app_id.is_some_and(|v| v != frame.app_id) {
                return Err("Network APPID mismatch".into());
            }
            if t.mac.is_some_and(|v| v != frame.dst) {
                return Err("Destination MAC mismatch".into());
            }
            if t.vlan
                .is_some_and(|v| Some(v) != frame.vlan.map(|tag| tag.id))
            {
                return Err("VLAN mismatch".into());
            }
            if t.priority
                .is_some_and(|v| Some(v) != frame.vlan.map(|tag| tag.priority))
            {
                return Err("VLAN priority mismatch".into());
            }
        }
        Ok(members)
    }
}

impl Snapshot {
    /// Project only configured instance suffixes. No projected target is ever
    /// used for discovery, inspection, or a write.
    pub fn compare(&self, block: &crate::reports::Block) -> String {
        let Some(ap) = self.access_point() else {
            return "No SCL selection".into();
        };
        let mut reports = ap.reports.iter().filter(|r| {
            if !r.indexed {
                return r.reference == block.reference;
            }
            block.reference.strip_prefix(&r.reference).is_some_and(|s| {
                s.len() == 2
                    && s.bytes().all(|b| b.is_ascii_digit())
                    && s.parse::<u8>().is_ok_and(|n| (1..=r.max).contains(&n))
            })
        });
        let Some(report) = reports.next() else {
            return "No corresponding SCL block".into();
        };
        if ap.ambiguous || reports.next().is_some() {
            return "Ambiguous SCL block".into();
        }
        let mut differences = Vec::new();
        if report.dataset != block.dataset {
            differences.push("dataset");
        }
        if report.conf_rev != Some(block.conf_rev) {
            differences.push("confRev");
        }
        if !report.rpt_id.is_empty() && report.rpt_id != block.rpt_id {
            differences.push("RptID");
        }
        match ap.members(&report.dataset) {
            Ok(members)
                if members
                    .iter()
                    .map(|m| m.label.replace(" [", "["))
                    .eq(block.members.iter().cloned()) => {}
            Ok(_) => differences.push("member names or order"),
            Err(_) => differences.push("unresolved SCL members"),
        }
        if differences.is_empty() {
            "SCL references and members match".into()
        } else {
            format!("SCL conflict in {}", differences.join(", "))
        }
    }
}
