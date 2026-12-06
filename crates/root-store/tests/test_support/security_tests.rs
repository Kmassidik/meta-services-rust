//! Ported Security store tests (`SecurityStoreTests.swift`, `SecurityBucketTests.swift`,
//! `SecurityPullerTests` ledger atomicity, and `DatabaseSecurityNotifier` / `SecurityNotifierStore`).

use parking_lot::Mutex;
use rusqlite::{params, Connection};
use std::collections::HashSet;
use std::sync::Arc;

use crate::security_store::{
    bans_in_force, evaluate_security_alerts, migrate_security_db, migrate_security_up_to,
    SecurityBaseline, SecurityEventType, SecurityHelperEvent, SecurityNotifierStore, SecurityPull,
    SecurityQuery, SecurityRange, SecurityStore, SecurityTime, SecurityTopRow,
    SecurityWatchedMachine, SecurityWindow, SECURITY_NOTIFY_KIND, SECURITY_NOTIFY_RECIPIENT,
    SECURITY_SCHEMA_VERSION,
};
use crate::test_support::fixtures::open_root_mem;

/// `2026-11-01T08:50:00Z` (exact timestamp from Swift `SecurityStoreTests` & `SecurityBucketTests`).
const NOW: i64 = 1_793_523_000;

fn ev(
    event_type: SecurityEventType,
    time: i64,
    user: Option<&str>,
    address: Option<&str>,
    count: i64,
    until: Option<i64>,
    method: Option<&str>,
) -> SecurityHelperEvent {
    SecurityHelperEvent {
        time,
        event_type,
        user: user.map(str::to_string),
        address: address.map(str::to_string),
        method: method.map(str::to_string),
        count: if event_type == SecurityEventType::FailedLogin {
            count
        } else {
            1
        },
        until,
        detail: None,
    }
}

fn failed_ev(time: i64, user: Option<&str>, address: Option<&str>, count: i64) -> SecurityHelperEvent {
    ev(SecurityEventType::FailedLogin, time, user, address, count, None, None)
}

fn mk_pull(events: Vec<SecurityHelperEvent>, cursor: &str, baseline: SecurityBaseline) -> SecurityPull {
    let received = events.len();
    SecurityPull {
        cursor: cursor.to_string(),
        reset: false,
        events,
        baseline,
        received,
        dropped: 0,
    }
}

#[test]
fn security_database_migrations_v1_to_v2_and_idempotency() {
    let raw = Connection::open_in_memory().expect("mem");
    migrate_security_up_to(&raw, 1).expect("step 1");
    raw.execute(
        "INSERT INTO failed_daily (day, machine, count, last_seen) VALUES ('2026-10-30', 'a', 5, '2026-10-30T10:00:00Z')",
        [],
    )
    .expect("seed v1");
    migrate_security_db(&raw).expect("step 2");
    migrate_security_db(&raw).expect("idempotent");

    let max_v: i64 = raw
        .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
        .expect("ver");
    let step_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM schema_version", [], |r| r.get(0))
        .expect("steps");
    assert_eq!(max_v, SECURITY_SCHEMA_VERSION);
    assert_eq!(step_count, 2);

    let daily_sum: i64 = raw
        .query_row("SELECT SUM(count) FROM failed_daily", [], |r| r.get(0))
        .expect("daily sum");
    assert_eq!(daily_sum, 5);
}

#[test]
fn security_time_bucket_starts_and_ranges_match_swift() {
    let p = |s: &str| SecurityTime::parse(s).expect("parse");
    assert_eq!(
        SecurityTime::bucket_start(p("2026-11-01T08:40:00Z")),
        "2026-11-01T08:40:00Z"
    );
    assert_eq!(
        SecurityTime::bucket_start(p("2026-11-01T08:49:59Z")),
        "2026-11-01T08:40:00Z"
    );
    assert_eq!(
        SecurityTime::bucket_start(p("2026-11-01T08:50:00Z")),
        "2026-11-01T08:50:00Z"
    );
    assert_eq!(
        SecurityTime::bucket_start(p("2026-10-31T23:59:59Z")),
        "2026-10-31T23:50:00Z"
    );
    assert_eq!(
        SecurityTime::bucket_start_after(p("2026-11-01T07:50:00Z")),
        "2026-11-01T08:00:00Z"
    );
    assert_eq!(
        SecurityTime::bucket_start_after(p("2026-11-01T07:55:00Z")),
        "2026-11-01T08:00:00Z"
    );

    let bucketed: Vec<SecurityRange> = SecurityRange::ALL
        .into_iter()
        .filter(|r| r.uses_buckets())
        .collect();
    assert_eq!(
        bucketed,
        vec![
            SecurityRange::Hour,
            SecurityRange::SixHours,
            SecurityRange::TwelveHours,
            SecurityRange::Day
        ]
    );
    assert_eq!(
        SecurityRange::Hour.window(NOW),
        SecurityWindow::Buckets {
            from: "2026-11-01T08:00:00Z".into()
        }
    );
    assert_eq!(
        SecurityRange::Day.window(NOW),
        SecurityWindow::Buckets {
            from: "2026-10-31T09:00:00Z".into()
        }
    );
    assert_eq!(
        SecurityRange::Week.window(NOW),
        SecurityWindow::Days {
            from: "2026-10-25".into()
        }
    );
}

#[test]
fn failed_logins_fold_into_daily_and_buckets_with_empty_sentinel_and_others_go_to_events() {
    let store = SecurityStore::open_in_memory().expect("open");
    store
        .record_page(
            &mk_pull(
                vec![
                    failed_ev(NOW - 100, Some("root"), Some("45.1.1.1"), 3),
                    failed_ev(NOW - 50, Some("root"), Some("45.1.1.1"), 2),
                    ev(
                        SecurityEventType::Login,
                        NOW - 40,
                        Some("root"),
                        Some("45.1.1.1"),
                        1,
                        None,
                        Some("key"),
                    ),
                    ev(
                        SecurityEventType::Blocked,
                        NOW - 30,
                        None,
                        Some("45.1.1.1"),
                        1,
                        None,
                        None,
                    ),
                ],
                "c1",
                SecurityBaseline::unknown(),
            ),
            "a",
            NOW,
        )
        .expect("record_page");

    let conn = store.connection();
    let guard = conn.lock();
    let daily_rows: i64 = guard
        .query_row("SELECT COUNT(*) FROM failed_daily", [], |r| r.get(0))
        .expect("daily rows");
    let daily_sum: i64 = guard
        .query_row("SELECT SUM(count) FROM failed_daily", [], |r| r.get(0))
        .expect("daily sum");
    let bucket_rows: i64 = guard
        .query_row("SELECT COUNT(*) FROM failed_buckets", [], |r| r.get(0))
        .expect("bucket rows");
    let bucket_sum: i64 = guard
        .query_row("SELECT SUM(count) FROM failed_buckets", [], |r| r.get(0))
        .expect("bucket sum");
    let event_rows: i64 = guard
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .expect("events");
    drop(guard);

    assert_eq!(daily_rows, 1);
    assert_eq!(daily_sum, 5);
    assert_eq!(bucket_rows, 1);
    assert_eq!(bucket_sum, 5);
    assert_eq!(event_rows, 2);
    assert_eq!(store.cursor("a").expect("cursor").as_deref(), Some("c1"));
    assert_eq!(
        store
            .state("a")
            .expect("state")
            .and_then(|s| s.last_reported)
            .as_deref(),
        Some("2026-11-01T08:50:00Z")
    );

    // Unknown user=None and address=None fold into a single '' sentinel row!
    let store2 = SecurityStore::open_in_memory().expect("open2");
    store2
        .record_page(
            &mk_pull(
                vec![
                    failed_ev(NOW - 20, None, None, 1),
                    failed_ev(NOW - 10, None, None, 2),
                ],
                "c1",
                SecurityBaseline::unknown(),
            ),
            "a",
            NOW,
        )
        .expect("none sentinel");
    let c2 = store2.connection();
    let g2 = c2.lock();
    let d_cnt: i64 = g2
        .query_row("SELECT COUNT(*) FROM failed_daily", [], |r| r.get(0))
        .expect("d_cnt");
    let b_cnt: i64 = g2
        .query_row("SELECT COUNT(*) FROM failed_buckets", [], |r| r.get(0))
        .expect("b_cnt");
    let b_sum: i64 = g2
        .query_row("SELECT SUM(count) FROM failed_buckets", [], |r| r.get(0))
        .expect("b_sum");
    assert_eq!(d_cnt, 1);
    assert_eq!(b_cnt, 1);
    assert_eq!(b_sum, 3);
}

#[test]
fn failed_page_rolls_back_atomically_leaving_cursor_unchanged() {
    let store = SecurityStore::open_in_memory().expect("open");
    store
        .record_page(
            &mk_pull(
                vec![failed_ev(NOW - 100, Some("root"), Some("1.1.1.1"), 1)],
                "old",
                SecurityBaseline::unknown(),
            ),
            "a",
            NOW,
        )
        .expect("initial");

    store
        .connection()
        .lock()
        .execute_batch(
            "CREATE TRIGGER no_logins BEFORE INSERT ON events WHEN NEW.type = 'login'
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .expect("trigger");

    let err = store.record_page(
        &mk_pull(
            vec![
                failed_ev(NOW - 50, Some("root"), Some("1.1.1.1"), 9),
                ev(
                    SecurityEventType::Login,
                    NOW - 40,
                    Some("root"),
                    Some("1.1.1.1"),
                    1,
                    None,
                    None,
                ),
            ],
            "new",
            SecurityBaseline::unknown(),
        ),
        "a",
        NOW,
    );
    assert!(err.is_err());
    assert_eq!(store.cursor("a").expect("cursor").as_deref(), Some("old"));
    assert_eq!(
        store.failed_totals_since_day("2026-10-01").expect("totals").get("a"),
        Some(&1)
    );
}

#[test]
fn retention_skips_old_ingest_and_prunes_90d_and_8d_buckets() {
    let store = SecurityStore::open_in_memory().expect("open");
    // 100d old events ignored on ingest
    let too_old = NOW - 100 * 86_400;
    store
        .record_page(
            &mk_pull(
                vec![
                    failed_ev(too_old, Some("root"), Some("1.1.1.1"), 7),
                    ev(
                        SecurityEventType::Login,
                        too_old,
                        Some("root"),
                        Some("1.1.1.1"),
                        1,
                        None,
                        None,
                    ),
                ],
                "c1",
                SecurityBaseline::unknown(),
            ),
            "a",
            NOW,
        )
        .expect("100d ignored");
    assert!(store
        .failed_totals_since_day("2020-01-01")
        .expect("empty")
        .is_empty());

    // 9d old failed_login goes to failed_daily, NOT failed_buckets
    store
        .record_page(
            &mk_pull(
                vec![
                    failed_ev(NOW - 9 * 86_400, Some("root"), Some("1.1.1.1"), 6),
                    failed_ev(NOW - 60, Some("root"), Some("1.1.1.1"), 1),
                ],
                "c2",
                SecurityBaseline::unknown(),
            ),
            "a",
            NOW,
        )
        .expect("9d vs 60s");
    {
        let conn = store.connection();
        let g = conn.lock();
        let b_sum: i64 = g
            .query_row("SELECT COALESCE(SUM(count), 0) FROM failed_buckets", [], |r| {
                r.get(0)
            })
            .expect("b_sum");
        let d_sum: i64 = g
            .query_row("SELECT COALESCE(SUM(count), 0) FROM failed_daily", [], |r| {
                r.get(0)
            })
            .expect("d_sum");
        assert_eq!(b_sum, 1);
        assert_eq!(d_sum, 7);

        // Seed rows past 90d and 8d cutoffs and prune
        g.execute(
            "INSERT INTO events (time, machine, type, count) VALUES (?1, 'gone', 'login', 1)",
            params![SecurityTime::text(NOW - 91 * 86_400)],
        )
        .expect("old event");
        g.execute(
            "INSERT INTO events (time, machine, type, count) VALUES (?1, 'gone', 'login', 1)",
            params![SecurityTime::text(NOW - 89 * 86_400)],
        )
        .expect("fresh event");
        g.execute(
            "INSERT INTO failed_daily (day, machine, count, last_seen) VALUES (?1, 'gone', 5, ?2)",
            params![
                SecurityTime::day(NOW - 91 * 86_400),
                SecurityTime::text(NOW - 91 * 86_400)
            ],
        )
        .expect("old daily");
        g.execute(
            "INSERT INTO failed_buckets (bucket_start, machine, count, last_seen) VALUES (?1, 'a', 3, ?1)",
            params![SecurityTime::text(NOW - 8 * 86_400 - 700)],
        )
        .expect("old bucket");
        g.execute(
            "INSERT INTO failed_buckets (bucket_start, machine, count, last_seen) VALUES (?1, 'a', 2, ?1)",
            params![SecurityTime::text(NOW - 7 * 86_400)],
        )
        .expect("7d bucket");
    }

    let pruned = store.prune(NOW).expect("prune");
    assert!(pruned >= 3);
    let conn = store.connection();
    let g = conn.lock();
    let ev_cnt: i64 = g
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .expect("ev_cnt");
    let b_sum: i64 = g
        .query_row("SELECT COALESCE(SUM(count), 0) FROM failed_buckets", [], |r| {
            r.get(0)
        })
        .expect("b_sum");
    assert_eq!(ev_cnt, 1);
    assert_eq!(b_sum, 3);
}

#[test]
fn blocked_now_top_8_nullif_buckets_daily_and_full_overview() {
    let store = SecurityStore::open_in_memory().expect("open");
    store
        .record_page(
            &mk_pull(
                vec![
                    ev(SecurityEventType::Blocked, NOW - 500, None, Some("1.1.1.1"), 1, None, None),
                    ev(SecurityEventType::Unblocked, NOW - 400, None, Some("1.1.1.1"), 1, None, None),
                    ev(SecurityEventType::Blocked, NOW - 300, None, Some("2.2.2.2"), 1, None, None),
                    ev(
                        SecurityEventType::Blocked,
                        NOW - 300,
                        None,
                        Some("3.3.3.3"),
                        1,
                        Some(NOW - 100),
                        None,
                    ),
                    ev(
                        SecurityEventType::Blocked,
                        NOW - 300,
                        None,
                        Some("4.4.4.4"),
                        1,
                        Some(NOW + 600),
                        None,
                    ),
                    ev(SecurityEventType::Unblocked, NOW - 400, None, Some("5.5.5.5"), 1, None, None),
                    ev(SecurityEventType::Blocked, NOW - 200, None, Some("5.5.5.5"), 1, None, None),
                    failed_ev(NOW - 250, Some("root"), Some("2.2.2.2"), 12),
                    failed_ev(NOW - 240, None, None, 99), // '' sentinel excluded from top lists!
                ],
                "c1",
                SecurityBaseline {
                    password_login: Some(false),
                    ban_tool: Some("running".into()),
                    firewall: Some(true),
                    auto_updates: None,
                    starts_after_reboot: None,
                    pending_updates: Some(2),
                },
            ),
            "a",
            NOW,
        )
        .expect("seed bans");

    let active = bans_in_force(
        &store.block_candidates_since_day("2026-10-25").expect("cands"),
        NOW,
    );
    let active_addrs: HashSet<String> = active.iter().map(|b| b.address.clone()).collect();
    assert_eq!(
        active_addrs,
        HashSet::from(["2.2.2.2".into(), "4.4.4.4".into(), "5.5.5.5".into()])
    );
    assert_eq!(
        active
            .iter()
            .find(|b| b.address == "2.2.2.2")
            .and_then(|b| b.attempts),
        Some(12)
    );
    assert_eq!(
        active
            .iter()
            .find(|b| b.address == "4.4.4.4")
            .and_then(|b| b.attempts),
        None
    );

    // Top 8 cap and NULLIF exclusion of '' sentinel
    let many: Vec<SecurityHelperEvent> = (1..=12)
        .map(|n| failed_ev(NOW - 100, Some(&format!("user{n}")), Some(&format!("9.9.9.{n}")), n))
        .collect();
    store
        .record_page(
            &mk_pull(many, "c2", SecurityBaseline::unknown()),
            "a",
            NOW,
        )
        .expect("many");
    let top_u = store.top_users_since_day("2026-10-25").expect("top_users");
    assert_eq!(top_u.len(), 8);
    assert_eq!(
        top_u[0],
        SecurityTopRow {
            name: "root".into(),
            count: 12
        }
    );
    assert!(top_u.iter().all(|r| !r.name.is_empty()));

    // Overview for short (1h -> buckets) and long (7d -> daily) ranges
    let known = vec![
        SecurityWatchedMachine::watched("a"),
        SecurityWatchedMachine::unwatched("unwatched-box"),
    ];
    let ov_1h = store
        .overview(SecurityRange::Hour, &known, NOW)
        .expect("ov 1h");
    assert_eq!(ov_1h.range, "1h");
    assert!(ov_1h.daily.is_empty());
    assert!(!ov_1h.buckets.is_empty());
    assert!(ov_1h.machines[0].reported);
    assert!(!ov_1h.machines[1].reported);
    assert_eq!(ov_1h.blocked_now.len(), 3);

    let ov_7d = store
        .overview(SecurityRange::Week, &known, NOW)
        .expect("ov 7d");
    assert!(!ov_7d.daily.is_empty());
    assert!(ov_7d.buckets.is_empty());
}

#[test]
fn events_page_union_all_paging_filters_and_like_escape() {
    let store = SecurityStore::open_in_memory().expect("open");
    let mut events: Vec<SecurityHelperEvent> = (0..30)
        .map(|i| {
            ev(
                SecurityEventType::Login,
                NOW - (i + 1) * 60,
                Some(&format!("u{i}")),
                Some("10.0.0.5"),
                1,
                None,
                Some("key"),
            )
        })
        .collect();
    events.push(failed_ev(NOW - 30, Some("root"), Some("45.1.1.1"), 4));
    events.push(failed_ev(NOW - 7_200, Some("admin"), Some("45.1.1.2"), 2));
    store
        .record_page(&mk_pull(events, "c1", SecurityBaseline::unknown()), "a", NOW)
        .expect("seed a");

    // Paging on 7d (30 logins + 2 daily failed_login slots = 32)
    let first = store
        .events_page(
            &SecurityQuery {
                page: 1,
                page_size: 10,
                ..SecurityQuery::default()
            },
            NOW,
        )
        .expect("p1");
    assert_eq!(first.total, 32);
    assert_eq!(first.events.len(), 10);
    assert_eq!(first.events[0].event_type, "failed_login");
    assert_eq!(first.events[0].count, Some(4));
    assert!(first.events[0].id.starts_with('f'));
    assert_eq!(first.events[1].count, None);
    assert_eq!(first.events[1].method.as_deref(), Some("key"));

    // Short range 1h uses bucket IDs ('b...')
    let short = store
        .events_page(
            &SecurityQuery {
                range: SecurityRange::Hour,
                event_type: Some(SecurityEventType::FailedLogin),
                ..SecurityQuery::default()
            },
            NOW,
        )
        .expect("1h failed");
    assert_eq!(short.total, 1);
    assert!(short.events[0].id.starts_with('b'));

    // Page size clamped to <= 100
    let clamped = store
        .events_page(
            &SecurityQuery {
                page_size: 999,
                ..SecurityQuery::default()
            },
            NOW,
        )
        .expect("clamped");
    assert_eq!(clamped.page_size, 100);

    // LIKE ? ESCAPE '!': '%', '_', and '!' are literal characters, not SQL wildcards
    let store_esc = SecurityStore::open_in_memory().expect("esc");
    store_esc
        .record_page(
            &mk_pull(
                vec![
                    ev(SecurityEventType::Login, NOW - 10, Some("a_b"), Some("1.1.1.1"), 1, None, None),
                    ev(SecurityEventType::Login, NOW - 20, Some("axb"), Some("1.1.1.1"), 1, None, None),
                    ev(SecurityEventType::Login, NOW - 30, Some("bang!user"), Some("1.1.1.1"), 1, None, None),
                ],
                "c1",
                SecurityBaseline::unknown(),
            ),
            "a",
            NOW,
        )
        .expect("seed esc");

    let underscore = store_esc
        .events_page(
            &SecurityQuery {
                text: "a_b".into(),
                ..SecurityQuery::default()
            },
            NOW,
        )
        .expect("a_b");
    assert_eq!(
        underscore.events.iter().map(|e| e.user.as_deref()).collect::<Vec<_>>(),
        vec![Some("a_b")]
    );
    let percent = store_esc
        .events_page(
            &SecurityQuery {
                text: "%".into(),
                ..SecurityQuery::default()
            },
            NOW,
        )
        .expect("%");
    assert_eq!(percent.total, 0);
    let bang = store_esc
        .events_page(
            &SecurityQuery {
                text: "bang!user".into(),
                ..SecurityQuery::default()
            },
            NOW,
        )
        .expect("!");
    assert_eq!(bang.total, 1);
}

#[test]
fn security_notifier_store_rate_limits_per_machine_key_day_and_writes_luca_notification() {
    let root_conn: Arc<Mutex<Connection>> = open_root_mem();
    let notifier = SecurityNotifierStore::from_conn(root_conn.clone());

    let events = vec![
        ev(
            SecurityEventType::Blocked,
            NOW,
            None,
            Some("45.1.1.1"),
            1,
            None,
            None,
        ),
        ev(
            SecurityEventType::Login,
            NOW,
            Some("root"),
            Some("9.9.9.9"),
            1,
            None,
            Some("password"),
        ),
        failed_ev(NOW, Some("root"), Some("45.1.1.1"), 25),
    ];

    let alerts = evaluate_security_alerts("dgx", &events, true);
    assert_eq!(alerts.len(), 4, "ban + pwlogin + threshold + newip");

    let sent_day1 = notifier
        .evaluate_and_send("dgx", &events, true, NOW)
        .expect("send day 1");
    assert_eq!(sent_day1, 4);

    // Repeating on same UTC day sends 0 duplicates
    let repeat_same_day = notifier
        .evaluate_and_send("dgx", &events, true, NOW + 60)
        .expect("repeat same day");
    assert_eq!(repeat_same_day, 0);

    // Next UTC day sends again with new day suffix
    let next_day = NOW + 86_400;
    assert!(notifier
        .send("dgx", "threshold", "Attack rate high on dgx", "detail", next_day)
        .expect("next day"));

    let guard = root_conn.lock();
    let total_notifs: i64 = guard
        .query_row(
            "SELECT COUNT(*) FROM notifications WHERE user = ?1 AND kind = ?2",
            params![SECURITY_NOTIFY_RECIPIENT, SECURITY_NOTIFY_KIND],
            |r| r.get(0),
        )
        .expect("notif count");
    assert_eq!(total_notifs, 5);

    let cmd_id_exists: i64 = guard
        .query_row(
            "SELECT COUNT(*) FROM notifications WHERE command_id = 'sec-dgx-threshold-2026-11-01'",
            [],
            |r| r.get(0),
        )
        .expect("synthetic command_id");
    assert_eq!(cmd_id_exists, 1);
}
