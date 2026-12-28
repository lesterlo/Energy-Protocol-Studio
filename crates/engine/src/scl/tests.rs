use super::*;
const LAB: &str = include_str!("../../../../docs/goose-lab.scd");
const CID: &str = include_str!(
    "../../../../third_party/libiec61850/examples/server_example_goose/simpleIO_direct_control_goose.cid"
);

#[test]
fn manual_choice_successful_replacement_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let session = crate::Session::open(dir.path().into()).unwrap();
    let store = session.scl();
    let file = dir.path().join("station.scd");
    std::fs::write(&file, LAB).unwrap();
    let load = || Catalog::open(&file).map(|c| store.replace(c));
    load().unwrap();
    let first = store.snapshot();
    assert!(first.selected.is_none());
    store.select(first.generation, 0).unwrap();
    let state = store.snapshot();
    let point = state.access_point().unwrap();
    assert_eq!(point.devices, ["Bay1", "Bay2", "Bay3"]);
    assert_eq!(
        point.datasets[2].members[1].label,
        "Bay3/GGIO1.AnIn1.mag.f [MX]"
    );
    assert!(state.catalog.unwrap().diagnostics.is_empty());

    std::fs::write(&file, "<SCL>").unwrap();
    assert!(load().is_err());
    assert_eq!(store.snapshot().selected, Some(0));
    assert_eq!(store.snapshot().generation, first.generation);
    store.replace(Catalog::parse(CID).unwrap());
    assert!(store.snapshot().selected.is_none());
    assert!(store.select(first.generation, 0).is_err());
    assert!(session.snapshot().profiles.is_empty());
    assert!(session.snapshot().active.is_none());
    assert!(!session.goose().snapshot().running);
    drop(session);
    let session = crate::Session::open(dir.path().into()).unwrap();
    assert!(session.scl().snapshot().catalog.is_none());
    assert!(session.scl().snapshot().selected.is_none());
}

#[test]
fn prefixed_icd_and_unresolved_members() {
    let icd = r#"<s:SCL xmlns:s="http://www.iec.ch/61850/2003/SCL" xmlns:f="urn:foreign">
        <s:IED name="Capability"><s:AccessPoint name="B"/></s:IED>
        <f:IED name="Ignored"><s:AccessPoint name="C"/></f:IED>
        <s:IED name="IED"><s:AccessPoint name="A"><s:Server><s:LDevice inst="1" ldName="Actual">
        <s:LN0><s:DataSet name="Events">
        <s:FCDA ldInst="1" prefix="a" lnClass="GGIO" lnInst="3" doName="Ind" fc="ST"/>
        <s:FCDA ldInst="1" prefix="a" lnClass="GGIO" lnInst="3" doName="Ind" daName="stVal" ix="0" fc="ST"/>
        <s:FCDA ldInst="1" fc="ST"/>
        </s:DataSet><s:GSEControl name="Trip" datSet="Events" confRev="1"/></s:LN0>
        <s:LN prefix="a" lnClass="GGIO" inst="3"/>
        </s:LDevice></s:Server></s:AccessPoint></s:IED>
        </s:SCL>"#;
    let catalog = Catalog::parse(icd).unwrap();
    assert_eq!(catalog.access_points.len(), 2);
    let ap = &catalog.access_points[1];
    let ds = &ap.datasets[0];
    assert_eq!(ds.members.len(), 3);
    assert_eq!(ds.members[0].label, "Actual/aGGIO3.Ind [ST]");
    assert_eq!(ds.members[1].label, "Actual/aGGIO3.Ind.stVal[0] [ST]");
    assert!(!ds.resolved);
    assert!(ap.goose[0].transport.is_none());
    assert!(catalog.diagnostics.len() >= 3);
}

#[test]
fn rejects_unsafe_malformed_or_oversized_input() {
    for source in [
        "<!DOCTYPE SCL [<!ENTITY e SYSTEM 'file:///etc/passwd'>]><SCL>&e;</SCL>",
        "<!DOCTYPE SCL SYSTEM 'https://example.com/doc.dtd'><SCL/>",
        "<SCL/>",
        "<SCL xmlns='urn:wrong'/>",
        "<s:SCL/>",
        r#"<SCL xmlns="http://www.iec.ch/61850/2003/SCL"><IED name="&bad;"/></SCL>"#,
        r#"<SCL xmlns="http://www.iec.ch/61850/2003/SCL"><IED></SCL>"#,
        r#"<SCL xmlns="http://www.iec.ch/61850/2003/SCL">"#,
        &LAB.repeat(2),
        &" ".repeat(xml::MAX_BYTES + 1),
        &LAB.replace("</SCL>", &format!("{}</SCL>", "<a/>".repeat(200_000))),
        &LAB.replace(
            "</SCL>",
            &format!("{}{}</SCL>", "<a>".repeat(64), "</a>".repeat(64)),
        ),
    ] {
        assert!(Catalog::parse(source).is_err());
    }
}

fn selected(source: &str) -> Snapshot {
    let store = Store::default();
    store.replace(Catalog::parse(source).unwrap());
    store.select(store.snapshot().generation, 0).unwrap();
    store.snapshot()
}

#[test]
fn frame_changes_recheck_mapping_without_changing_raw_values() {
    use iec61850::goose::{Simulator, decode};
    let s = selected(LAB);
    let packets = Simulator::default().tick(0);
    for (i, packet) in packets.iter().enumerate() {
        let frame = decode(packet).unwrap();
        let labels = s.mapping(&frame).unwrap();
        assert_eq!(labels.len(), 3);
        assert!(labels[0].label.starts_with(&format!("Bay{}/", i + 1)));
    }
    let f = decode(&packets[0]).unwrap();
    let mut changed = f.clone();
    changed.data_set.push('x');
    assert!(s.mapping(&changed).unwrap_err().contains("Dataset"));
    changed = f.clone();
    changed.conf_rev += 1;
    assert!(s.mapping(&changed).unwrap_err().contains("confRev"));
    changed = f.clone();
    changed.values.pop();
    assert!(s.mapping(&changed).unwrap_err().contains("count"));
    changed = f.clone();
    changed.go_id.clear();
    assert!(s.mapping(&changed).unwrap_err().contains("GoID"));
    changed = f.clone();
    changed.app_id += 1;
    assert!(s.mapping(&changed).unwrap_err().contains("APPID"));
    changed = f.clone();
    changed.dst[5] += 1;
    assert!(s.mapping(&changed).unwrap_err().contains("MAC"));
    changed = f.clone();
    changed.vlan.as_mut().unwrap().priority = 1;
    assert!(s.mapping(&changed).unwrap_err().contains("priority"));
    let zero = selected(&LAB.replace(">064<", ">000<"));
    changed = f.clone();
    changed.vlan.as_mut().unwrap().id = 0;
    assert!(zero.mapping(&changed).is_ok());
    changed.vlan = None;
    assert!(zero.mapping(&changed).unwrap_err().contains("VLAN"));
    assert_eq!(f, decode(&packets[0]).unwrap());
}

#[test]
fn ambiguous_and_unresolved_references_do_not_map() {
    use iec61850::goose::{Simulator, decode};
    let frame = decode(&Simulator::default().tick(0)[0]).unwrap();
    for bad in [
        LAB.replacen("</LN0>", r#"<DataSet name="TripSet"/></LN0>"#, 1),
        LAB.replacen("</LN0>", r#"<GSEControl name="Trip"/></LN0>"#, 1),
        LAB.replacen("</IED>", r#"<AccessPoint name="A1"/></IED>"#, 1),
        LAB.replacen("lnInst=\"1\"", "lnInst=\"2\"", 1),
        LAB.replacen(">064<", ">Invalid<", 1),
    ] {
        let state = selected(&bad);
        assert!(state.mapping(&frame).is_err());
        assert!(!state.catalog.unwrap().diagnostics.is_empty());
    }
}

#[test]
fn upstream_cid_shared_transport_still_requires_exact_control_and_dataset() {
    use iec61850::goose::{Simulator, Vlan, decode};
    let state = selected(CID);
    let controls = &state.access_point().unwrap().goose;
    let mut f = decode(&Simulator::default().tick(0)[0]).unwrap();
    f.app_id = 0x1000;
    f.vlan = Some(Vlan { id: 1, priority: 4 });
    for (i, control) in controls.iter().enumerate() {
        f.go_cb_ref = control.reference.clone();
        f.data_set = control.dataset.clone();
        f.go_id = control.go_id.clone();
        f.conf_rev = 2;
        f.values
            .resize(if i == 0 { 8 } else { 4 }, f.values[0].clone());
        assert!(state.mapping(&f).is_ok());
        f.data_set = controls[1 - i].dataset.clone();
        assert!(state.mapping(&f).is_err());
    }
}

#[test]
fn live_report_names_and_order_are_authoritative() {
    let s = selected(include_str!("../../../../docs/loopback.cid"));
    let mut b = crate::reports::Block {
        reference: "SyntheticLD0/GGIO1.RP.Events01".into(),
        buffered: false,
        rpt_id: "Live".into(),
        dataset: "SyntheticLD0/GGIO1$Events".into(),
        conf_rev: 1,
        entry_id: None,
        entry_time_ms: None,
        enabled: false,
        reserved: None,
        resv_tms: None,
        owner: None,
        triggers: 1,
        options: 0,
        buf_ms: 0,
        integrity_ms: 0,
        members: vec![
            "SyntheticLD0/GGIO1.Values.mag[MX]".into(),
            "SyntheticLD0/GGIO1.Values.flag[MX]".into(),
        ],
        unavailable: None,
    };
    assert!(s.compare(&b).contains("match"));
    b.members.reverse();
    b.conf_rev = 2;
    assert!(s.compare(&b).contains("order"));
    assert!(s.compare(&b).contains("confRev"));
    b.reference = "SyntheticLD0/GGIO1.RP.Events02".into();
    assert!(s.compare(&b).contains("No corresponding"));
}
