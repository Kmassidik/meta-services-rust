//! Machine monitoring: live stats, 10s ring buffer history, latency prober, and 30d network usage.

pub mod history;
pub mod latency;
pub mod net_usage;
pub mod routes;
pub mod shared_readings;
pub mod stats_parse;

pub use history::{stagger_offset_ms, HistoryGpu, HistoryPoint, HistoryReply, StatsHistory};
pub use latency::LatencyService;
pub use net_usage::{NetSeriesReply, NetUsageCollector, NetUsageDailyReply, NetUsageReply};
pub use routes::router;
pub use shared_readings::{ReadingKind, SharedReadings, StatsReading, StatsReply};
pub use stats_parse::{parse_machine_stats, MachineStats, StatsParseError};
