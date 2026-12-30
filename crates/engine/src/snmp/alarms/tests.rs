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
    assert!(matches!(
        a.active()[0].latest.revision,
        Revision::Sequence {
            sequence: u32::MAX,
            ..
        }
    ));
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

fn catalog() -> Catalog {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("station.mib");
    std::fs::write(&path, include_str!("quality.mib")).unwrap();
    Catalog::from_files(&[path]).unwrap()
}

fn sample(c: &Catalog, name: &str, ticks: u32, state: Option<i32>) -> Notice {
    let mut n = event("unused", 1, false);
    n.oid = c.resolve(name).unwrap();
    n.bindings.truncate(2);
    n.bindings[0].value = Value::TimeTicks(ticks);
    n.bindings[1].value = Value::ObjectIdentifier(n.oid.clone());
    n.bindings.push(VarBind::new(
        c.resolve("labRevision.0").unwrap(),
        Value::from("f0ab"),
    ));
    if let Some(value) = state {
        n.bindings.push(VarBind::new(
            c.resolve("labState.0").unwrap(),
            Value::Integer(value),
        ));
    }
    n
}

fn quality(c: &Catalog, ticks: u32, fresh: bool) -> Notice {
    sample(
        c,
        "labQualityChange",
        ticks,
        Some(if fresh { 9 } else { 7 }),
    )
}

fn deliver(a: &mut Alarms, c: &Catalog, n: Notice) -> Outcome {
    a.receive_with_catalog(n, c);
    a.history()[0].outcome
}

#[test]
fn loaded_mib_identifies_test_but_never_raises_for_an_arbitrary_enum() {
    let c = catalog();
    let mut a = Alarms::default();
    let mut test = sample(&c, "labTest", 20, None);
    expect(&mut a, test.clone(), Outcome::Unknown);
    for reply in [Reply::Trap, Reply::Sent] {
        test.reply = reply;
        assert_eq!(deliver(&mut a, &c, test.clone()), Outcome::Test);
        assert_eq!(a.history()[0].notice.reply, reply);
        assert_eq!(a.history()[0].acknowledged, None);
    }
    assert_eq!(
        deliver(&mut a, &c, sample(&c, "labFanChange", 30, Some(7))),
        Outcome::Notification
    );
    assert!(a.active().is_empty());
    assert_eq!(a.history().len(), 4);
}

#[test]
fn quality_changes_advance_ordering_through_repeats_and_start_new_occurrences() {
    let c = catalog();
    let mut a = Alarms::default();
    assert_eq!(
        deliver(&mut a, &c, quality(&c, 100, false)),
        Outcome::Raised
    );
    let first = &a.active()[0];
    assert_eq!(first.first, "14:08:32");
    assert_eq!(first.latest.severity, Severity::Warning);
    assert_eq!(first.latest.id, "1");
    assert!(a.acknowledge(1));
    let mut repeat = quality(&c, 120, false);
    repeat.source.set_port(1162);
    repeat.reply = Reply::Trap;
    assert_eq!(deliver(&mut a, &c, repeat), Outcome::Duplicate);
    assert_eq!(deliver(&mut a, &c, quality(&c, 110, true)), Outcome::Late);
    assert_eq!(
        deliver(&mut a, &c, quality(&c, 120, true)),
        Outcome::Conflict
    );
    assert!(matches!(
        a.active()[0].latest.revision,
        Revision::Uptime { ticks: 120, .. }
    ));
    assert_eq!(a.unacknowledged(), 0);
    assert_eq!(
        deliver(&mut a, &c, quality(&c, 130, true)),
        Outcome::Cleared
    );
    assert_eq!(a.history()[0].acknowledged, Some(true));
    assert!(a.active().is_empty());
    assert_eq!(
        deliver(&mut a, &c, quality(&c, 160, true)),
        Outcome::Duplicate
    );
    assert_eq!(deliver(&mut a, &c, quality(&c, 150, false)), Outcome::Late);
    assert_eq!(
        deliver(&mut a, &c, quality(&c, 170, false)),
        Outcome::Raised
    );
    assert_eq!(a.unacknowledged(), 1);
    assert_ne!(a.active()[0].number, 1);
    assert_eq!(a.counters.gaps, 0);
    // A synthetic ID can coincide with the local quality ID.
    let id = a.active()[0].latest.id.clone();
    expect(&mut a, event(&id, 1, false), Outcome::Raised);
    assert_eq!(a.active().len(), 2);
}

#[test]
fn uptime_rollover_and_agent_start_do_not_clear_or_reset_acknowledgment() {
    let c = catalog();
    let mut a = Alarms::default();
    assert_eq!(
        deliver(&mut a, &c, quality(&c, u32::MAX - 10, false)),
        Outcome::Raised
    );
    assert!(a.acknowledge(1));
    assert_eq!(
        deliver(&mut a, &c, quality(&c, 200, false)),
        Outcome::Duplicate
    );
    let mut other = quality(&c, 100, false);
    other.source = "127.0.0.2:1161".parse().unwrap();
    assert_eq!(deliver(&mut a, &c, other.clone()), Outcome::Raised);
    assert_eq!(
        deliver(&mut a, &c, sample(&c, "labTest", 2, None)),
        Outcome::Test
    );
    assert_eq!(deliver(&mut a, &c, quality(&c, 5, true)), Outcome::Late);
    assert_eq!(
        deliver(&mut a, &c, sample(&c, "labAgentStarted", 2, None)),
        Outcome::Notification
    );
    assert_eq!(a.active().len(), 2);
    assert_eq!(a.unacknowledged(), 1);
    other.bindings[0].value = Value::TimeTicks(4);
    other.bindings[3].value = Value::Integer(9);
    assert_eq!(deliver(&mut a, &c, other), Outcome::Late);
    assert_eq!(
        deliver(&mut a, &c, quality(&c, 5, false)),
        Outcome::Duplicate
    );
    assert_eq!(deliver(&mut a, &c, quality(&c, 3, true)), Outcome::Late);
    assert_eq!(deliver(&mut a, &c, quality(&c, 6, true)), Outcome::Cleared);
    assert_eq!(a.history()[0].acknowledged, Some(true));
    assert_eq!(a.active().len(), 1);
}

#[test]
fn malformed_quality_notifications_cannot_clear_a_warning() {
    let c = catalog();
    let mut a = Alarms::default();
    assert_eq!(deliver(&mut a, &c, quality(&c, 10, false)), Outcome::Raised);
    let clear = quality(&c, 20, true);
    for (i, value) in [
        (0, Value::Integer(20)),
        (2, Value::from("bad")),
        (2, Value::from("zzzz")),
        (2, Value::Integer(4)),
        (3, Value::Integer(88)),
        (3, Value::Gauge32(9)),
    ] {
        let mut n = clear.clone();
        n.bindings[i].value = value;
        assert!(matches!(deliver(&mut a, &c, n), Outcome::Invalid(_)));
    }
    let mut missing = clear.clone();
    missing.bindings.pop();
    let mut extra = clear.clone();
    extra.bindings.push(clear.bindings[3].clone());
    let mut wrong = clear.clone();
    wrong.bindings[3].oid = wrong.bindings[3].oid.child(0);
    let mut swapped = clear.clone();
    swapped.bindings.swap(2, 3);
    for n in [missing, extra, wrong, swapped] {
        assert!(matches!(deliver(&mut a, &c, n), Outcome::Invalid(_)));
    }
    assert_eq!(a.active().len(), 1);
}
