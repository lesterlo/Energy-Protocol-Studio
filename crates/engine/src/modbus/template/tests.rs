use super::*;
use crate::modbus::decode::Order;
use serde_json::{Value as Json, json};

fn parse(json: Json) -> Result<Template, String> {
    Template::parse(&serde_json::to_vec(&json).unwrap())
}

fn gateway(fields: Json) -> Json {
    let mut point = json!({"id":"p","display_name":"Point"});
    point
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    json!({"id":"test","display_name":"Test","points":[point]})
}

#[test]
fn defaults_and_odd_length_in_gateway_profile() {
    let t = parse(gateway(json!({}))).unwrap();
    let p = &t.points[0];
    assert_eq!((p.fc, p.address, p.quantity()), (3, 0, 1));
    assert_eq!(p.format, Format::default());
    let t=parse(gateway(json!({"address":65534,"type":"ascii","length":3,"word_order":"low-first","invalid_raw":["414243"]}))).unwrap();
    let p = &t.points[0];
    assert_eq!(p.format.order, Order::Cdab);
    assert_eq!(p.quantity(), 2);
    assert_eq!(p.format.decode(b"D AB").unwrap(), Value::Text("ABD".into()));
    assert!(p.format.decode(b"C AB").is_err());
}

#[test]
fn malformed_gateway_profiles() {
    for fields in [
        json!({"function_code":5}),
        json!({"function_code":1}),
        json!({"type":"raw"}),
        json!({"address":65535,"type":"f32"}),
        json!({"reference":"LD/LLN0"}),
        json!({"type":"bcd","length":9}),
        json!({"bit_offset":15,"bit_width":2}),
        json!({"invalid_raw":["ffff"]}),
        json!({"invalid_raw":["0000","0000"]}),
        json!({"invalid_raw":["000000"]}),
        json!({"id":"internal-meter"}),
        json!({"word_order":"little"}),
        json!({"address":-1}),
    ] {
        assert!(parse(gateway(fields.clone())).is_err(), "{fields}");
    }
    let mut duplicate = gateway(json!({}));
    duplicate["points"] = json!([duplicate["points"][0], duplicate["points"][0]]);
    assert!(parse(duplicate).is_err());
    let mut oversized = serde_json::to_vec(&gateway(json!({}))).unwrap();
    oversized.resize(512 * 1024 + 1, b' ');
    assert!(Template::parse(&oversized).is_err());
}

fn register_map() -> Json {
    json!({
        "schema":"ept.modbus-register-map.v1","product":"demo","register_map_version":7,
        "catalog_digest":"fixture",
        "addressing":{"protocol_address_base":0,"register_width_bits":16,"multiword_order":"high_word_first"},
        "registers":[{
            "function_code":4,"function":"read_input_registers","table":"input_registers",
            "address":10,"address_hex":"0x000A","last_address":11,"last_address_hex":"0x000B",
            "words":2,"data_type":"float32","source":"Voltage","source_kind":"measurement",
            "period":"instant","attribute":"value","attribute_index":0,"compatibility_alias":true
        }],
        "blocks":[{
            "function_code":4,"function":"read_input_registers","table":"input_registers",
            "base_address":0,"base_address_hex":"0x0000","last_address":15,"last_address_hex":"0x000F",
            "size_words":16,"name":"Measurement block"
        }]
    })
}

#[test]
fn vendor_namespace_requires_the_same_version_and_register_validation() {
    let mut map = register_map();
    for schema in [
        ".modbus-register-map.v1",
        "a.b.modbus-register-map.v1",
        "A1c.modbus-register-map.v1",
        "abcd.modbus-register-map.v1",
        "abc.modbus-register-map.v2",
        "abc.modbus-register-map.v1.extra",
    ] {
        map["schema"] = json!(schema);
        assert!(parse(map.clone()).is_err(), "{schema}");
    }
    let schema = "abc.modbus-register-map.v1";
    map["schema"] = json!(schema);
    assert_eq!(parse(map.clone()).unwrap().schema, schema);
    map["registers"][0]["function_code"] = json!(6);
    assert!(parse(map).is_err());
}

#[test]
fn map_keeps_metadata_and_reads_only_mapped_words() {
    let t = parse(register_map()).unwrap();
    assert_eq!(t.catalog_digest.as_deref(), Some("fixture"));
    assert_eq!(t.blocks[0].quantity, 16);
    assert_eq!(t.points[0].attribute_index, Some(0));
    assert!(t.points[0].compatibility_alias);
    assert_eq!(
        t.groups(&[0]).unwrap()[0].request,
        Request::Read {
            fc: 4,
            address: 10,
            quantity: 2
        }
    );
    for (path, value) in [
        ("/schema", json!("unknown")),
        ("/addressing/protocol_address_base", json!(1)),
        ("/registers/0/function_code", json!(5)),
        ("/registers/0/data_type", json!("uint64")),
        ("/registers/0/address_hex", json!("0x0000")),
        ("/blocks/0/size_words", json!(15)),
        ("/registers/0/table", json!("holding_registers")),
    ] {
        let mut map = register_map();
        *map.pointer_mut(path).unwrap() = value;
        assert!(parse(map).is_err(), "{path}");
    }
}

#[test]
fn grouping_respects_limits_gaps_and_overlaps() {
    let mut t = parse(gateway(json!({}))).unwrap();
    t.points.clear();
    for (fc, addresses) in [(1, 0..=2000), (3, 0..=125), (3, 65535..=65535), (4, 0..=0)] {
        t.points.extend(addresses.map(|address| Point {
            fc,
            address,
            ..Point::default()
        }));
    }
    t.points.push(t.points[2001].clone());
    let mut selection = (0..t.points.len()).rev().collect::<Vec<_>>();
    selection.push(2001);
    let g = t.groups(&selection).unwrap();
    assert_eq!(g.len(), 6);
    assert_eq!(g[0].indices.len(), 2000);
    assert_eq!(g[2].indices.len(), 126);
    assert_eq!(
        g[2].request,
        Request::Read {
            fc: 3,
            address: 0,
            quantity: 125
        }
    );
    assert_eq!(
        g[4].request,
        Request::Read {
            fc: 3,
            address: 65535,
            quantity: 1
        }
    );
    assert!(t.groups(&[]).is_err());
    assert!(t.groups(&[t.points.len()]).is_err());
}
