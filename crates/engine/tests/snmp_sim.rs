//! Exercise the same opt-in alarm sequence as the command line, on ephemeral ports.
#[path = "../examples/snmp_sim/agent.rs"]
mod agent;
#[path = "../examples/snmp_sim/notifications.rs"]
mod notifications;

use engine::snmp::{
    Config, Session, Value, Version,
    alarms::{Alarms, Outcome},
    listener::{Listener, Reply},
};
use std::{
    net::{Ipv4Addr, UdpSocket},
    time::Duration,
};
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn snmp_sim_alarm_sequence_during_polling() {
    use Outcome::*;
    let agent = agent::spawn(0).await.unwrap();
    let mut manager = Session::default();
    manager
        .connect(Config {
            port: agent.bound_addresses()[0].local_addr.port(),
            ..Config::default()
        })
        .unwrap();
    timeout(Duration::from_secs(3), async {
        while manager.busy {
            manager.update();
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    assert!(manager.ready);
    manager
        .watch_add(async_snmp::oid!(1, 3, 6, 1, 2, 1, 1, 3, 0))
        .unwrap();
    manager.poll(true, 100).unwrap();

    let mut ids = std::collections::HashSet::new();
    let dir = tempfile::tempdir().unwrap();
    for version in [Version::V2c, Version::V3] {
        let local = Ipv4Addr::LOCALHOST;
        let port = UdpSocket::bind((local, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let cfg = Config {
            port,
            version,
            username: "reader".into(),
            context: "lab".into(),
            auth_password: "example-auth".into(),
            priv_password: "example-priv".into(),
            ..Config::default()
        };
        let mut listener = Listener::default();
        listener
            .start(cfg, local.into(), false, dir.path())
            .unwrap();
        timeout(Duration::from_secs(5), async {
            while !listener.ready {
                listener.update(|_| unreachable!());
                assert!(listener.error.is_none());
                sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap();

        let mut alarms = Alarms::default();
        let reads_before = manager.traffic.len();
        let observe = async {
            while alarms.counters.received < 8 {
                manager.update();
                assert!(manager.error.is_none());
                listener.update(|notice| {
                    assert_eq!(notice.version, version);
                    alarms.receive(notice);
                    if alarms.counters.received == 1 {
                        let first = alarms.active().front().unwrap();
                        assert_eq!(first.latest.measurement, Some(2535));
                        assert!(ids.insert(first.latest.id.clone()));
                        assert!(alarms.acknowledge(first.number));
                    }
                    if alarms.counters.received == 5 {
                        assert_eq!(alarms.active().len(), 2);
                        assert_eq!(alarms.unacknowledged(), 1);
                        let latest = alarms.active().front().unwrap();
                        assert!(latest.acknowledged);
                        assert_eq!(latest.count, 2);
                        assert_eq!(latest.latest.measurement, Some(2580));
                    }
                });
                sleep(Duration::from_millis(2)).await;
            }
        };
        timeout(Duration::from_secs(8), async {
            let (sent, ()) = tokio::join!(
                notifications::run(&agent, version, port, Duration::from_millis(40)),
                observe
            );
            sent.unwrap();
        })
        .await
        .unwrap();
        listener.stop();
        assert_eq!(listener.dropped + listener.rejected, 0);
        assert!(alarms.active().is_empty());
        assert!(!alarms.counters.incomplete());
        let outcomes = alarms
            .history()
            .iter()
            .rev()
            .map(|r| (r.outcome, r.notice.reply))
            .collect::<Vec<_>>();
        assert_eq!(
            outcomes,
            [
                (Raised, Reply::Sent),
                (Raised, Reply::Trap),
                (Updated, Reply::Sent),
                (Duplicate, Reply::Sent),
                (Late, Reply::Sent),
                (Unknown, Reply::Trap),
                (Cleared, Reply::Sent),
                (Cleared, Reply::Sent),
            ]
        );
        assert_eq!(alarms.history()[1].acknowledged, Some(true));
        assert!(manager.polling && manager.traffic.len() > reads_before + 2);
        assert!(matches!(
            manager.watches[0].latest,
            Some(Value::TimeTicks(_))
        ));
    }
    manager.disconnect();
    agent.shutdown().await.unwrap();
}
