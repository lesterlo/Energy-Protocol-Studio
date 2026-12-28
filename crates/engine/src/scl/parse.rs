use super::{AccessPoint, Catalog, Control, Dataset, Member, Report, Transport, xml::Node};
use std::collections::{HashMap, HashSet};

type AddressKey<'a> = (&'a str, &'a str, &'a str, &'a str);
type Addresses<'a> = HashMap<AddressKey<'a>, Option<Transport>>;

fn transport(node: &Node) -> Option<Transport> {
    let mut result = Transport::default();
    let mut seen = HashSet::new();
    for addr in node.children("Address") {
        for p in addr.children("P") {
            let key = p.attr("type");
            if !seen.insert(key) {
                return None;
            }
            let raw = p.text.trim();
            let hex = || u16::from_str_radix(raw, 16).ok();
            match key {
                "APPID" => result.app_id = Some(hex()?),
                "VLAN-ID" => result.vlan = Some(hex().filter(|id| *id <= 4095)?),
                "VLAN-PRIORITY" => result.priority = Some(raw.parse().ok().filter(|n| *n <= 7)?),
                "MAC-Address" => {
                    let mut octets = raw.split(['-', ':']);
                    let mut mac = [0; 6];
                    for byte in &mut mac {
                        *byte = u8::from_str_radix(octets.next()?, 16).ok()?;
                    }
                    if octets.next().is_some() {
                        return None;
                    }
                    result.mac = Some(mac);
                }
                _ => {}
            }
        }
    }
    Some(result)
}

pub fn catalog(root: &Node) -> Catalog {
    let mut out = Catalog::default();
    let mut addresses = Addresses::new();
    for cap in root
        .children("Communication")
        .flat_map(|c| c.children("SubNetwork"))
        .flat_map(|n| n.children("ConnectedAP"))
    {
        for gse in cap.children("GSE") {
            let key = (
                cap.attr("iedName"),
                cap.attr("apName"),
                gse.attr("ldInst"),
                gse.attr("cbName"),
            );
            addresses
                .entry(key)
                .and_modify(|a| *a = None)
                .or_insert_with(|| transport(gse));
        }
    }
    let mut names = HashMap::new();
    for ied in root.children("IED") {
        let name = ied.attr("name");
        if ied.children("AccessPoint").next().is_none() {
            out.diagnostics
                .push(format!("IED {name} has no access point"));
        }
        for ap in ied.children("AccessPoint") {
            let mut point = AccessPoint {
                ied: name.into(),
                name: ap.attr("name").into(),
                ..Default::default()
            };
            if let Some(index) = names.insert((name, ap.attr("name")), out.access_points.len()) {
                point.ambiguous = true;
                out.access_points[index].ambiguous = true;
                out.diagnostics
                    .push(format!("Duplicate access point {name} / {}", point.name));
            }
            if point.name.is_empty() || name.is_empty() {
                point.ambiguous = true;
                out.diagnostics.push("Unnamed IED or access point".into());
            }
            devices(&mut point, ap, &addresses, &mut out.diagnostics);
            out.access_points.push(point);
        }
    }
    if out.access_points.is_empty() {
        out.diagnostics
            .push("No IED access points in this file".into());
    }
    out
}

fn nodes(device: &Node) -> impl Iterator<Item = &Node> {
    device
        .children
        .iter()
        .filter(|n| matches!(n.name.as_str(), "LN0" | "LN"))
}

fn ln_name(n: &Node, instance: &str) -> String {
    if n.name == "LN0" {
        return "LLN0".into();
    }
    format!(
        "{}{}{}",
        n.attr("prefix"),
        n.attr("lnClass"),
        n.attr(instance)
    )
}

fn devices(point: &mut AccessPoint, ap: &Node, addresses: &Addresses, warnings: &mut Vec<String>) {
    let mut domains = HashMap::new();
    let mut node_counts = HashMap::new();
    let mut used_domains = HashSet::new();
    let mut datasets = HashSet::new();
    let mut controls = HashSet::new();
    let mut duplicates = HashSet::new();
    let devices = || ap.children("Server").flat_map(|s| s.children("LDevice"));
    for device in devices() {
        let inst = device.attr("inst");
        let domain = match device.attr("ldName") {
            "" => format!("{}{inst}", point.ied),
            ld_name => ld_name.to_owned(),
        };
        if inst.is_empty()
            || !used_domains.insert(domain.clone())
            || domains.insert(inst, domain.clone()).is_some()
        {
            point.ambiguous = true;
            warnings.push(format!(
                "{domain} has a missing or ambiguous logical device reference"
            ));
        }
        for ln in nodes(device) {
            *node_counts.entry((inst, ln_name(ln, "inst"))).or_insert(0) += 1;
        }
        point.devices.push(domain);
    }
    if point.devices.is_empty() {
        warnings.push(format!(
            "{} / {} has no local logical devices",
            point.ied, point.name
        ));
    }
    for (device, domain) in devices().zip(&point.devices) {
        for ln in nodes(device) {
            let base = format!("{domain}/{}", ln_name(ln, "inst"));
            for n in &ln.children {
                let name = n.attr("name");
                match n.name.as_str() {
                    "DataSet" => {
                        let reference = format!("{base}${name}");
                        if !datasets.insert(reference.clone()) {
                            duplicates.insert(reference.clone());
                            warnings.push(format!("Duplicate dataset {reference}"));
                        }
                        let members: Vec<_> = n
                            .children("FCDA")
                            .map(|f| member(f, &domains, &node_counts))
                            .collect();
                        let resolved = !members.is_empty()
                            && !name.is_empty()
                            && members.iter().all(|m| m.resolved);
                        if !resolved {
                            warnings.push(format!(
                                "{reference} has missing members or unresolved FCDA expansion"
                            ));
                        }
                        point.datasets.push(Dataset {
                            reference,
                            members,
                            resolved,
                        });
                    }
                    "GSEControl" => {
                        let reference = format!("{base}$GO${name}");
                        let key = (
                            point.ied.as_str(),
                            point.name.as_str(),
                            device.attr("inst"),
                            name,
                        );
                        let (address, mut problem) = match addresses.get(&key) {
                            None => {
                                warnings.push(format!(
                                    "{reference} has no GSE address. Transport cannot be checked."
                                ));
                                (None, None)
                            }
                            Some(Some(t)) => (Some(t.clone()), None),
                            _ => (None, Some("Ambiguous or invalid GSE address".to_owned())),
                        };
                        let conf_rev = n.attr("confRev").parse().ok();
                        if !matches!(n.attr("type"), "" | "GOOSE")
                            || name.is_empty()
                            || conf_rev.is_none()
                            || n.attr("datSet").is_empty()
                        {
                            problem = Some("Unsupported or incomplete GSE control".into());
                        }
                        if !controls.insert(reference.clone()) {
                            warnings.push(format!("Duplicate control {reference}"));
                        }
                        if let Some(p) = &problem {
                            warnings.push(format!("{reference} — {p}"));
                        }
                        point.goose.push(Control {
                            reference,
                            dataset: format!("{base}${}", n.attr("datSet")),
                            conf_rev,
                            go_id: n.attr("appID").into(),
                            transport: address,
                            problem,
                        });
                    }
                    "ReportControl" => {
                        let kind = if matches!(n.attr("buffered"), "true" | "1") {
                            "BR"
                        } else {
                            "RP"
                        };
                        point.reports.push(Report {
                            reference: format!("{base}.{kind}.{name}"),
                            dataset: format!("{base}${}", n.attr("datSet")),
                            conf_rev: n.attr("confRev").parse().ok(),
                            rpt_id: n.attr("rptID").into(),
                            indexed: !matches!(n.attr("indexed"), "false" | "0"),
                            max: n
                                .children("RptEnabled")
                                .next()
                                .and_then(|e| e.attr("max").parse().ok())
                                .unwrap_or(1),
                        });
                    }
                    _ => {}
                }
            }
        }
    }
    for (reference, dataset) in point
        .goose
        .iter()
        .map(|g| (&g.reference, &g.dataset))
        .chain(point.reports.iter().map(|r| (&r.reference, &r.dataset)))
    {
        if !datasets.contains(dataset) || duplicates.contains(dataset) {
            warnings.push(format!("{reference} — unresolved dataset {dataset}"));
        }
    }
}

fn member(
    f: &Node,
    domains: &HashMap<&str, String>,
    node_counts: &HashMap<(&str, String), u32>,
) -> Member {
    let inst = f.attr("ldInst");
    let node = ln_name(f, "lnInst");
    let fc = f.attr("fc");
    let da = f.attr("daName");
    let object = f.attr("doName");
    let ix = f.attr("ix");
    let resolved = !inst.is_empty()
        && domains.contains_key(inst)
        && node_counts.get(&(inst, node.clone())) == Some(&1)
        && !f.attr("lnClass").is_empty()
        && !fc.is_empty()
        && !object.is_empty()
        && (ix.is_empty() || ix.parse::<u32>().is_ok());
    let ld = domains.get(inst).map_or("?", String::as_str);
    let mut label = format!("{ld}/{node}.{object}");
    if !da.is_empty() {
        label.push('.');
        label.push_str(da);
    }
    if !ix.is_empty() {
        label.push_str(&format!("[{ix}]"));
    }
    label.push_str(&format!(" [{fc}]"));
    Member { label, resolved }
}
