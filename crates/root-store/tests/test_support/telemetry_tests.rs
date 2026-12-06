//! Ported Monitor & Office Telemetry store tests (`LatencyStoreTests`, `LatencyWindowTests`,
//! `NetUsageStoreTests`, `NetSeriesStoreTests`, `OfficeMinuteStoreTests`) + edge cases.

use crate::telemetry_store::{
    local_midnight, local_month_start, LatencyRange, LatencySample, LatencyStore, NetMinute,
    NetMinuteStore, NetSeriesPoint, NetSeriesRange, NetUsageFigures, NetUsageRange, OfficeMinute,
    OfficeMinuteStore, OFFICE_UTC_OFFSET_MINUTES, SECONDS_PER_DAY, SECONDS_PER_HOUR,
};
use crate::test_support::fixtures::open_root_mem;

const NOW: i64 = 1_800_000_000;

#[test]
fn latency_recorded_samples_read_back_filter_replace_and_prune() {
    let conn = open_root_mem();
    let store = LatencyStore::from_conn(conn);

    store
        .record_batch(&[
            LatencySample::new("a", 100, Some(7)),
            LatencySample::new("a", 110, None),
            LatencySample::new("b", 50, Some(3)),
        ])
        .expect("record");
    assert_eq!(
        store.samples("a", 0).expect("samples a"),
        vec![
            LatencySample::new("a", 100, Some(7)),
            LatencySample::new("a", 110, None),
        ]
    );
    assert_eq!(
        store.samples("a", 105).expect("since 105"),
        vec![LatencySample::new("a", 110, None)]
    );

    // Same (machine_id, at) replaces existing row
    store
        .record_batch(&[LatencySample::new("a", 100, Some(9))])
        .expect("replace");
    assert_eq!(
        store.samples("a", 0).expect("after replace")[0],
        LatencySample::new("a", 100, Some(9))
    );

    // Prune older than 105 deletes b@50 and a@100, keeps a@110
    let pruned = store.prune_older_than(105).expect("prune");
    assert_eq!(pruned, 2);
    assert_eq!(
        store.samples("a", 0).expect("remaining a"),
        vec![LatencySample::new("a", 110, None)]
    );
    assert!(store.samples("b", 0).expect("remaining b").is_empty());
}

#[test]
fn latency_windows_summary_90s_and_660s_buckets_and_failed_only_bucket() {
    let conn = open_root_mem();
    let store = LatencyStore::from_conn(conn);
    let week_secs = 7 * SECONDS_PER_DAY;
    let since = NOW - week_secs;

    let mut batch = Vec::new();
    let mut expected_failed = 0i64;
    // Older: every 600s for 7d minus 1h
    let older_steps = (week_secs - SECONDS_PER_HOUR) / 600;
    for i in 0..older_steps {
        let ms = if i % 5 == 0 {
            expected_failed += 1;
            None
        } else {
            Some(8)
        };
        batch.push(LatencySample::new("up", since + i * 600, ms));
    }
    // Recent: every 10s for last 1h
    let recent_steps = SECONDS_PER_HOUR / 10;
    for i in 0..recent_steps {
        let ms = if i % 10 == 4 {
            expected_failed += 1;
            None
        } else {
            Some(5)
        };
        batch.push(LatencySample::new("up", NOW - SECONDS_PER_HOUR + i * 10, ms));
    }
    let total_inserted = batch.len() as i64;
    store.record_batch(&batch).expect("record up");

    // Machine "down": all failed for 1h
    let down_batch: Vec<LatencySample> = (0..recent_steps)
        .map(|i| LatencySample::new("down", NOW - SECONDS_PER_HOUR + i * 10, None))
        .collect();
    store.record_batch(&down_batch).expect("record down");

    // 7d summary counts every row
    let summary = store.summary("up", since).expect("summary");
    assert_eq!(summary.count, total_inserted);
    assert_eq!(summary.failed, expected_failed);
    assert_eq!(summary.max_ms, Some(8));
    assert_eq!(summary.last_ms, Some(5));

    // 7d series (660s buckets, <= 1000 points, oldest first)
    let week_series = store.series("up", LatencyRange::Week, NOW).expect("7d");
    assert!(week_series.points.len() <= 1_000);
    assert!(!week_series.points.is_empty());
    assert!((week_series.points[0].t - since).abs() <= 660);
    let sorted_ts: Vec<i64> = {
        let mut v: Vec<i64> = week_series.points.iter().map(|p| p.t).collect();
        v.sort_unstable();
        v
    };
    assert_eq!(
        week_series.points.iter().map(|p| p.t).collect::<Vec<_>>(),
        sorted_ts
    );

    // 24h series (90s buckets, <= 1000 points)
    let day_series = store.series("up", LatencyRange::Day, NOW).expect("24h");
    assert!(day_series.points.len() <= 1_000);
    assert!(!day_series.points.is_empty());
    assert!((day_series.points[0].t - (NOW - SECONDS_PER_DAY)).abs() <= 90);

    // 1h series
    let hour_series = store.series("up", LatencyRange::Hour, NOW).expect("1h");
    assert_eq!(hour_series.points.len(), 360);

    // Down machine: every bucket has ms == None, last_millis == None
    let down_pts = store
        .buckets("down", NOW - SECONDS_PER_HOUR, 90, 1_000)
        .expect("down buckets");
    assert!(!down_pts.is_empty());
    assert!(down_pts.iter().all(|p| p.ms.is_none()));
    assert_eq!(store.last_millis("down").expect("last down"), None);
    assert_eq!(store.last_millis("up").expect("last up"), Some(5));
    assert_eq!(store.last_millis("nobody").expect("last nobody"), None);
}

#[test]
fn net_minute_additive_upsert_usage_windows_and_utc7_daily_cut() {
    let conn = open_root_mem();
    let store = NetMinuteStore::from_conn(conn);

    // Additive upsert keeps sum of bytes/samples and MAX of peaks
    store
        .record(&[NetMinute::new("a", 10, 100.0, 10.0, 50.0, 1.0, 2)])
        .expect("part 1");
    store
        .record(&[NetMinute::new("a", 10, 40.0, 5.0, 20.0, 9.0, 1)])
        .expect("part 2");
    assert_eq!(
        store.usage("a", 0, 100_000).expect("usage"),
        NetUsageFigures::new(140.0, 15.0, 50.0, 9.0)
    );

    // Window boundary [since, until) and machine isolation
    store
        .record(&[
            NetMinute::new("a", 20, 1_000.0, 0.0, 1.0, 1.0, 1),
            NetMinute::new("b", 10, 999.0, 0.0, 1.0, 1.0, 1),
        ])
        .expect("more");
    assert_eq!(store.usage("a", 10 * 60, 20 * 60).expect("win").in_bytes, 140.0);
    assert_eq!(
        store.usage("none", 0, 100_000).expect("empty"),
        NetUsageFigures::new(0.0, 0.0, 0.0, 0.0)
    );

    // UTC+7 midnight cut: 16:59 UTC (23:59 WIB) vs 17:01 UTC (00:01 WIB next day)
    let before_midnight = 1_794_675_540 / 60;
    let after_midnight = 1_794_675_660 / 60;
    let store2 = NetMinuteStore::from_conn(open_root_mem());
    store2
        .record(&[
            NetMinute::new("a", beforeMidnight_val(before_midnight), 100.0, 0.0, 5.0, 1.0, 1),
            NetMinute::new("a", after_midnight, 200.0, 0.0, 5.0, 1.0, 1),
            NetMinute::new("b", after_midnight, 50.0, 0.0, 5.0, 1.0, 1),
        ])
        .expect("midnight rows");
    let days_a = store2
        .daily_totals(Some("a"), 0, after_midnight + 1, OFFICE_UTC_OFFSET_MINUTES)
        .expect("days a");
    assert_eq!(
        days_a.iter().map(|d| d.day_start).collect::<Vec<_>>(),
        vec![1_794_589_200, 1_794_675_600]
    );
    assert_eq!(
        days_a.iter().map(|d| d.in_bytes).collect::<Vec<_>>(),
        vec![100.0, 200.0]
    );
    let days_all = store2
        .daily(None, after_midnight, after_midnight + 1)
        .expect("days all");
    assert_eq!(days_all[0].in_bytes, 250.0);

    // Prune older than minute 15
    store.delete_older_than(15).expect("prune");
    assert_eq!(store.usage("a", 0, 100_000).expect("after prune").in_bytes, 1_000.0);
    assert_eq!(store.usage("b", 0, 100_000).expect("b pruned").in_bytes, 0.0);
}

const fn beforeMidnight_val(v: i64) -> i64 {
    v
}

#[test]
fn net_series_120s_900s_3600s_buckets_quiet_scaling_and_limit() {
    let conn = open_root_mem();
    let store = NetMinuteStore::from_conn(conn);
    let first_minute = 600; // epoch 36_000

    let minutes: Vec<NetMinute> = (0..180)
        .map(|offset| {
            NetMinute::new(
                "a",
                first_minute + offset,
                60.0,
                12.0,
                if offset % 2 == 0 { 5.0 } else { 9.0 },
                if offset % 2 == 0 { 1.0 } else { 2.0 },
                1,
            )
        })
        .collect();
    store.record(&minutes).expect("record 3h");

    let pts = store.series("a", 0, 100_000, 120, 1_000).expect("120s");
    assert_eq!(pts.len(), 90);
    assert_eq!(pts[0], NetSeriesPoint::from_bucket(36_000, 120.0, 24.0, 9.0, 2.0, 120));
    assert_eq!(pts[0].in_bps, 1.0);
    assert!((pts[0].out_bps - 0.2).abs() < 1e-9);
    assert_eq!(pts.last().map(|p| p.t), Some(36_000 + 89 * 120));

    // Limit keeps newest points oldest first
    let capped = store.series("a", 600, 610, 120, 2).expect("limit 2");
    assert_eq!(
        capped.iter().map(|p| p.t).collect::<Vec<_>>(),
        vec![36_360, 36_480]
    );

    // Quiet bucket divides by full bucket width (not sample count)
    let store_q = NetMinuteStore::from_conn(open_root_mem());
    store_q
        .record(&[NetMinute::new("a", 800, 120.0, 0.0, 3.0, 0.0, 1)])
        .expect("quiet");
    assert_eq!(
        store_q.series("a", 0, 100_000, 120, 1_000).expect("quiet pts"),
        vec![NetSeriesPoint {
            t: 48_000,
            in_bps: 1.0,
            out_bps: 0.0,
            in_peak_bps: 3.0,
            out_peak_bps: 0.0,
        }]
    );

    // Named ranges: 24h (120s), 7d (900s), 30d (3600s)
    assert_eq!(NetSeriesRange::H24.bucket_seconds(), 120);
    assert_eq!(NetSeriesRange::D7.bucket_seconds(), 900);
    assert_eq!(NetSeriesRange::D30.bucket_seconds(), 3_600);
    store_q
        .record(&[NetMinute::new("a", NOW / 60 - 1, 3_600.0, 0.0, 10.0, 0.0, 6)])
        .expect("recent");
    assert_eq!(
        store_q.machine_series("a", NetSeriesRange::D30, NOW).expect("30d")[0].in_bps,
        1.0
    );
}

#[test]
fn net_usage_ranges_today_month_30d_and_local_clock_math() {
    // 2026-11-15T01:00:00Z = 2026-11-15T08:00:00+07:00
    let now_secs = 1_794_704_400;
    let midnight = local_midnight(now_secs, 420);
    assert_eq!(now_secs - midnight, 8 * 3_600);
    let month_start = local_month_start(now_secs, 420);
    assert_eq!(midnight - month_start, 14 * SECONDS_PER_DAY);

    let store = NetMinuteStore::from_conn(open_root_mem());
    store
        .record(&[
            NetMinute::new("m1", (now_secs - 60) / 60, 500.0, 100.0, 10.0, 2.0, 6),
            NetMinute::new("m1", (now_secs - 2 * SECONDS_PER_DAY) / 60, 1_000.0, 0.0, 20.0, 0.0, 6),
            NetMinute::new("m1", (now_secs - 20 * SECONDS_PER_DAY) / 60, 2_000.0, 0.0, 30.0, 0.0, 6),
        ])
        .expect("seed ranges");
    assert_eq!(
        store.usage_for_range("m1", NetUsageRange::Today, now_secs).expect("today").in_bytes,
        500.0
    );
    assert_eq!(
        store.usage_for_range("m1", NetUsageRange::Month, now_secs).expect("month").in_bytes,
        1_500.0
    );
    assert_eq!(
        store.usage_for_range("m1", NetUsageRange::ThirtyDays, now_secs).expect("30d").in_bytes,
        3_500.0
    );
}

#[test]
fn office_minute_store_additive_upsert_wan_isolation_utc7_daily_and_prune() {
    let conn = open_root_mem();
    let store = OfficeMinuteStore::from_conn(conn);

    store
        .record(&[OfficeMinute::new(19, 10, 100.0, 10.0, 50.0, 1.0, 2)])
        .expect("p1");
    store
        .record(&[OfficeMinute::new(19, 10, 40.0, 5.0, 20.0, 9.0, 1)])
        .expect("p2");
    assert_eq!(
        store.usage(19, 0, 100_000).expect("wan 19"),
        NetUsageFigures::new(140.0, 15.0, 50.0, 9.0)
    );

    store
        .record(&[
            OfficeMinute::new(19, 20, 1_000.0, 0.0, 5.0, 1.0, 1),
            OfficeMinute::new(20, 10, 999.0, 0.0, 5.0, 1.0, 1),
        ])
        .expect("wan 20");
    assert_eq!(store.usage(19, 10 * 60, 20 * 60).expect("win").in_bytes, 140.0);
    assert_eq!(store.usage(21, 0, 100_000).expect("wan 21").in_bytes, 0.0);

    // UTC+7 daily cut and multi-WAN sum
    let store2 = OfficeMinuteStore::from_conn(open_root_mem());
    let before_midnight = 1_794_675_540 / 60;
    let after_midnight = 1_794_675_660 / 60;
    store2
        .record(&[
            OfficeMinute::new(19, before_midnight, 100.0, 0.0, 5.0, 1.0, 1),
            OfficeMinute::new(20, after_midnight, 200.0, 0.0, 5.0, 1.0, 1),
            OfficeMinute::new(19, after_midnight, 50.0, 0.0, 5.0, 1.0, 1),
        ])
        .expect("wan midnight");
    let days = store2.daily(0, after_midnight + 1).expect("daily");
    assert_eq!(
        days.iter().map(|d| d.day_start).collect::<Vec<_>>(),
        vec![1_794_589_200, 1_794_675_600]
    );
    assert_eq!(
        days.iter().map(|d| d.in_bytes).collect::<Vec<_>>(),
        vec![100.0, 250.0]
    );

    // Delete older than minute 15
    store.delete_older_than(15).expect("prune");
    assert_eq!(store.usage(19, 0, 100_000).expect("19").in_bytes, 1_000.0);
    assert_eq!(store.usage(20, 0, 100_000).expect("20").in_bytes, 0.0);
}
