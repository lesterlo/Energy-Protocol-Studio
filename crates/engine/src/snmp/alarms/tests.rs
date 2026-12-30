use super::*;
use crate::snmp::{Oid, Version};

fn event(id: &str, seq: u32, cleared: bool) -> Notice {
    let oid = Oid::from_slice(profile::METER_ALARM);
    let mut bindings = vec![
        VarBind::new(Oid::new([1, 3, 6, 1, 2, 1, 1, 3, 0]), Value::TimeTicks(800)),
        VarBind::new(
            Oid::new([1, 3, 6, 1, 6, 3, 1, 1, 4, 1, 0]),
            Value::ObjectIdentifier(oid.clone()),
        ),
    ];
    for (i, value) in [
        Value::Integer(1001),
        Value::from(id),
        Value::from("input-A"),
        Value::Integer(1),
        Value::Integer(if cleared { 2 } else { 1 }),
        Value::Gauge32(seq),
        Value::from(&[7, 234, 12, 30, 14, 8, 31, 5, b'+', 0, 0][..]),
        Value::from("Voltage high"),
        Value::Integer(2535),
        Value::Integer(2500),
    ]
    .into_iter()
    .enumerate()
    {
        bindings.push(VarBind::new(
            Oid::new([1, 3, 6, 1, 4, 1, 32473, 1, 3, i as u32 + 1, 0]),
            value,
        ));
    }
    Notice {
        time: "14:08:32".into(),
        source: "127.0.0.1:1161".parse().unwrap(),
        version: Version::V3,
        level: Some(crate::snmp::SecurityLevel::AuthPriv),
        oid,
        bindings,
        reply: Reply::Sent,
        bytes: 350,
    }
}

fn expect(alarms: &mut Alarms, notice: Notice, outcome: Outcome) {
    alarms.receive(notice);
    assert_eq!(alarms.history()[0].outcome, outcome);
}

#[test]
fn ack_is_local_and_survives_updates_until_a_terminal_clear() {
    let mut a = Alarms::default();
    let mut n = event("A", 1, false);
    expect(&mut a, n.clone(), Outcome::Raised);
    assert_eq!(a.unacknowledged(), 1);
    assert!(a.acknowledge(1));
    assert_eq!(a.history()[0].notice.reply, Reply::Sent);
    n.source.set_port(1169);
    n.reply = Reply::Trap;
    n.bindings[0].value = Value::TimeTicks(900);
    expect(&mut a, n.clone(), Outcome::Duplicate);
    n.bindings[5].value = Value::Integer(2);
    expect(&mut a, n.clone(), Outcome::Conflict);
    n.bindings[7].value = Value::Gauge32(2);
    expect(&mut a, n.clone(), Outcome::Updated);
    assert_eq!(a.severities(), [0, 1, 0, 0, 0]);
    assert_eq!(a.active()[0].count, 2);
    assert_eq!(a.active()[0].first, "2026-12-30T14:08:31.5Z");
    assert_eq!(a.unacknowledged(), 0);
    expect(&mut a, event("A", 1, false), Outcome::Late);
    expect(&mut a, event("A", 3, true), Outcome::Conflict);
    n.bindings[6].value = Value::Integer(2);
    n.bindings[7].value = Value::Gauge32(3);
    expect(&mut a, n.clone(), Outcome::Cleared);
    expect(&mut a, n, Outcome::Duplicate);
    assert_eq!(a.history()[1].acknowledged, Some(true));
    assert!(!a.acknowledge(1));
    assert!(a.active().is_empty());
    expect(&mut a, event("A", 4, false), Outcome::Late);
    expect(&mut a, event("B", 1, false), Outcome::Raised);
    assert_eq!(a.unacknowledged(), 1);
    assert_eq!(a.counters.received, 10);
    assert!(!a.counters.incomplete());
}

#[test]
fn gaps_and_clear_first_are_scoped_by_source_and_occurrence() {
    let mut a = Alarms::default();
    expect(&mut a, event("A", 2, true), Outcome::Cleared);
    assert!(a.history()[0].gap);
    expect(&mut a, event("A", 1, false), Outcome::Late);
    assert!(a.active().is_empty());
    let mut other = event("A", 1, false);
    other.source = "127.0.0.2:1161".parse().unwrap();
    expect(&mut a, other, Outcome::Raised);
    expect(&mut a, event("B", 1, false), Outcome::Raised);
    for (index, value) in [(2, Value::Integer(1002)), (4, Value::from("input-B"))] {
        let mut n = event("B", 2, false);
        n.bindings[index].value = value;
        expect(&mut a, n, Outcome::Conflict);
    }
    assert_eq!(a.active().len(), 2);
    expect(&mut a, event("B", u32::MAX, false), Outcome::Updated);
    expect(&mut a, event("B", 1, false), Outcome::Late);
    assert_eq!(a.active()[0].latest.sequence, u32::MAX);
    assert_eq!(a.counters.gaps, 2);
    assert!(a.counters.incomplete());
}

#[test]
fn unknown_or_invalid_notifications_only_enter_history() {
    let mut a = Alarms::default();
    let mut other = event("A", 1, false);
    other.oid = other.oid.child(0);
    other.bindings[1].value = Value::ObjectIdentifier(other.oid.clone());
    expect(&mut a, other, Outcome::Unknown);
    for (i, value) in [
        (2, Value::Integer(0)),
        (3, Value::from("")),
        (4, Value::from("tab\t")),
        (5, Value::Integer(6)),
        (6, Value::Integer(3)),
        (7, Value::Gauge32(0)),
        (7, Value::UInteger32(1)),
        (
            8,
            Value::from(&[7, 234, 2, 29, 14, 8, 31, 0, b'+', 0, 0][..]),
        ),
        (
            8,
            Value::from(&[7, 234, 12, 30, 14, 8, 31, 0, b'+', 1, 0][..]),
        ),
        (9, Value::from(&[b' '; 256][..])),
        (10, Value::Gauge32(1)),
        (11, Value::Null),
    ] {
        let mut n = event("A", 1, false);
        n.bindings[i].value = value;
        a.receive(n);
    }
    for (i, j) in [(3, 4), (10, 11)] {
        let mut n = event("A", 1, false);
        n.bindings.swap(i, j);
        a.receive(n);
    }
    let mut n = event("A", 1, false);
    n.bindings[10] = n.bindings[11].clone();
    a.receive(n);
    let mut n = event("A", 1, false);
    n.bindings.truncate(9);
    a.receive(n);
    assert!(a.active().is_empty());
    assert!(
        a.history()
            .iter()
            .rev()
            .skip(1)
            .all(|r| matches!(r.outcome, Outcome::Invalid(_)))
    );
    let mut n = event(" A ", 1, false);
    n.bindings.remove(10);
    expect(&mut a, n, Outcome::Raised);
    let alarm = &a.active()[0].latest;
    assert_eq!(alarm.id, " A ");
    assert_eq!((alarm.measurement, alarm.threshold), (None, Some(2500)));
}

#[test]
fn state_does_not_depend_on_history_or_exceed_its_own_limits() {
    let mut a = Alarms::default();
    for i in 0..MAX_ACTIVE {
        expect(&mut a, event(&i.to_string(), 1, false), Outcome::Raised);
    }
    expect(&mut a, event("extra", 1, false), Outcome::Overload);
    assert_eq!(a.counters.overloaded, 1);
    assert_eq!(a.active().len(), MAX_ACTIVE);
    for i in 0..MAX_RETIRED + 1 {
        expect(
            &mut a,
            event(&format!("closed-{i}"), 2, true),
            Outcome::Cleared,
        );
    }
    assert_eq!(a.retired.len(), MAX_RETIRED);
    assert_eq!(a.counters.forgotten, 1);
    assert_eq!(a.history().len(), MAX_HISTORY);
    assert_eq!(a.counters.evicted, a.counters.received - MAX_HISTORY as u64);
    assert!(a.acknowledge(1));
    expect(&mut a, event("0", 2, true), Outcome::Cleared);
    assert_eq!(a.history()[0].acknowledged, Some(true));
    expect(&mut a, event("extra", 1, false), Outcome::Raised);
    assert_eq!(a.active().len(), MAX_ACTIVE);
}

#[test]
fn large_decoded_bindings_hit_the_byte_limit_before_the_count_limit() {
    let mut a = Alarms::default();
    expect(&mut a, event("A", 1, false), Outcome::Raised);
    let mut n = event("B", 1, false);
    n.bindings[3].value = Value::from(&[b' '; 60_000][..]);
    n.bytes = 60_400;
    for _ in 0..200 {
        a.receive(n.clone());
    }
    assert!(a.retained <= HISTORY_BYTES);
    assert!(a.counters.evicted > 0);
    assert!(a.history().len() < 200);
    assert_eq!(a.active()[0].latest.id, "A");
}
