//! Container GPU memory booking store (`GpuLimit/GpuBookingStore.swift` + `RootCore/GpuLimit/GpuBooking.swift`).

use crate::db::{Database, DatabaseError, SqlValue};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;

/// Megabytes per gigabyte (`1024`).
pub const MEGABYTES_PER_GB: i64 = 1_024;

/// GPU capacity inputs passed into [`GpuBookingStore::book`] (`GpuRoom` in `GpuBooking.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuRoom {
    pub announces_limit: bool,
    pub total_gb: Option<i64>,
    pub booked_gb: i64,
}

/// Summary of card memory on a machine (`GpuBookingSummary` in `GpuBooking.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuBookingSummary {
    #[serde(alias = "totalGb")]
    pub total_gb: i64,
    #[serde(alias = "bookedGb")]
    pub booked_gb: i64,
    #[serde(alias = "freeGb")]
    pub free_gb: i64,
}

/// Structured refusal when a GPU memory booking cannot fit (`GpuBookingRefusal` in `GpuBooking.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuBookingRefusal {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_gb: Option<i64>,
}

/// Pure GPU booking math matching `RootCore/GpuLimit/GpuBooking.swift`.
pub struct GpuBooking;

impl GpuBooking {
    pub const HELPER_TOO_OLD_CODE: &'static str = "helper_too_old";
    pub const HELPER_TOO_OLD_MESSAGE: &'static str = "Update the helper on this machine first.";
    pub const UNKNOWN_MEMORY_CODE: &'static str = "gpu_memory_unknown";
    pub const UNKNOWN_MEMORY_MESSAGE: &'static str =
        "This machine does not say how much memory its card has, so a limit cannot be booked.";
    pub const NOT_AVAILABLE_CODE: &'static str = "gpu_memory_not_available";

    /// Whole gigabytes on the first GPU (`memory_mb / 1024`), or `None` when absent or `<= 0`.
    pub fn total_gb_from_first_memory_mb(first_memory_mb: Option<i64>) -> Option<i64> {
        let mb = first_memory_mb?;
        if mb <= 0 {
            return None;
        }
        Some(mb / MEGABYTES_PER_GB)
    }

    /// Builds a [`GpuBookingSummary`] when `total` is known.
    pub fn summary(total: Option<i64>, booked: i64) -> Option<GpuBookingSummary> {
        let total_gb = total?;
        Some(GpuBookingSummary {
            total_gb,
            booked_gb: booked,
            free_gb: (total_gb - booked).max(0),
        })
    }

    /// Checks whether `requested_gb` fits in `room`, returning `Some(GpuBookingRefusal)` when refused.
    pub fn refusal(room: &GpuRoom, requested_gb: i64) -> Option<GpuBookingRefusal> {
        if !room.announces_limit {
            return Some(GpuBookingRefusal {
                code: Self::HELPER_TOO_OLD_CODE.to_owned(),
                message: Self::HELPER_TOO_OLD_MESSAGE.to_owned(),
                free_gb: None,
            });
        }
        let Some(total) = room.total_gb else {
            return Some(GpuBookingRefusal {
                code: Self::UNKNOWN_MEMORY_CODE.to_owned(),
                message: Self::UNKNOWN_MEMORY_MESSAGE.to_owned(),
                free_gb: None,
            });
        };
        let free = (total - room.booked_gb).max(0);
        if requested_gb <= free {
            return None;
        }
        Some(GpuBookingRefusal {
            code: Self::NOT_AVAILABLE_CODE.to_owned(),
            message: format!("Only {free} GB of the card's {total} GB is still free to book."),
            free_gb: Some(free),
        })
    }
}

/// Errors returned by [`GpuBookingStore::book`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GpuBookingError {
    #[error("{}: {}", .0.code, .0.message)]
    Refused(GpuBookingRefusal),
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl GpuBookingError {
    /// Extracts the [`GpuBookingRefusal`] when refused by capacity or helper capability.
    pub fn refusal(&self) -> Option<&GpuBookingRefusal> {
        let Self::Refused(refusal) = self else {
            return None;
        };
        Some(refusal)
    }
}

/// Per-machine container GPU memory booking store (`workload_gpu_booking` table).
#[derive(Debug, Clone)]
pub struct GpuBookingStore {
    database: Database,
}

impl GpuBookingStore {
    /// Creates a `GpuBookingStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Atomically checks free GPU memory inside a `BEGIN IMMEDIATE` transaction (ignoring `room.booked_gb`
    /// in favor of the live database sum) and inserts/updates the booking for `(machine, key)`.
    pub fn book(
        &self,
        machine: &str,
        key: &str,
        gb: i64,
        room: &GpuRoom,
        now: i64,
    ) -> Result<(), GpuBookingError> {
        self.database.try_transaction(|_conn| {
            let current = GpuRoom {
                announces_limit: room.announces_limit,
                total_gb: room.total_gb,
                booked_gb: self.booked_gb(machine)?,
            };
            if let Some(refusal) = GpuBooking::refusal(&current, gb) {
                return Err(GpuBookingError::Refused(refusal));
            }
            self.database.execute(
                "INSERT INTO workload_gpu_booking (machine_id, workload_id, gpu_memory_gb, created_at) \
                 VALUES (?, ?, ?, ?) \
                 ON CONFLICT (machine_id, workload_id) DO UPDATE SET \
                   gpu_memory_gb = excluded.gpu_memory_gb, created_at = excluded.created_at",
                &[
                    SqlValue::text(machine),
                    SqlValue::text(key),
                    SqlValue::Int(gb),
                    SqlValue::Int(now),
                ],
            )?;
            Ok(())
        })
    }

    /// Sums all booked GPU GB on `machine` (stopped VMs and in-flight creates included).
    pub fn booked_gb(&self, machine: &str) -> Result<i64, DatabaseError> {
        let rows = self.database.query(
            "SELECT COALESCE(SUM(gpu_memory_gb), 0) AS booked FROM workload_gpu_booking WHERE machine_id = ?",
            &[SqlValue::text(machine)],
        )?;
        Ok(rows.first().map(|r| r.int("booked")).unwrap_or(0))
    }

    /// Alias for [`GpuBookingStore::booked_gb`].
    pub fn total_booked(&self, machine: &str) -> Result<i64, DatabaseError> {
        self.booked_gb(machine)
    }

    /// Returns all bookings on `machine` mapped by `workload_id -> gpu_memory_gb`.
    pub fn bookings(&self, machine: &str) -> Result<HashMap<String, i64>, DatabaseError> {
        let rows = self.database.query(
            "SELECT workload_id, gpu_memory_gb FROM workload_gpu_booking WHERE machine_id = ?",
            &[SqlValue::text(machine)],
        )?;
        let mut map = HashMap::with_capacity(rows.len());
        for row in &rows {
            map.entry(row.string_owned("workload_id"))
                .or_insert_with(|| row.int("gpu_memory_gb"));
        }
        Ok(map)
    }

    /// Moves a booking from a `rc-*` create command ID to the created `workload` ID (`UPDATE OR REPLACE`).
    pub fn move_booking(&self, machine: &str, from: &str, to: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "UPDATE OR REPLACE workload_gpu_booking SET workload_id = ? WHERE machine_id = ? AND workload_id = ?",
            &[
                SqlValue::text(to),
                SqlValue::text(machine),
                SqlValue::text(from),
            ],
        )?;
        Ok(())
    }

    /// Releases a single booking `(machine, key)`.
    pub fn release(&self, machine: &str, key: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM workload_gpu_booking WHERE machine_id = ? AND workload_id = ?",
            &[SqlValue::text(machine), SqlValue::text(key)],
        )?;
        Ok(())
    }

    /// Releases all bookings on `machine`.
    pub fn release_machine(&self, machine: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM workload_gpu_booking WHERE machine_id = ?",
            &[SqlValue::text(machine)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Migrations;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    const NOW: i64 = 1_800_000_000;
    const ROOM_32: GpuRoom = GpuRoom {
        announces_limit: true,
        total_gb: Some(32),
        booked_gb: 0,
    };

    fn setup() -> GpuBookingStore {
        let db = Database::open_in_memory().expect("open db");
        Migrations::migrate(&db).expect("migrate");
        GpuBookingStore::new(db)
    }

    #[test]
    fn bookings_sum_per_machine_last_gb_fits_and_next_refused() {
        let store = setup();
        store.book("dgx", "a", 4, &ROOM_32, NOW).expect("book a");
        store.book("dgx", "b", 8, &ROOM_32, NOW).expect("book b");
        store
            .book("other", "c", 16, &ROOM_32, NOW)
            .expect("book other");

        assert_eq!(store.booked_gb("dgx").expect("dgx"), 12);
        assert_eq!(store.total_booked("other").expect("other"), 16);
        assert_eq!(store.booked_gb("nobody").expect("nobody"), 0);
        assert_eq!(
            store.bookings("dgx").expect("map"),
            HashMap::from([("a".to_owned(), 4), ("b".to_owned(), 8)])
        );

        store.book("dgx", "d", 20, &ROOM_32, NOW).expect("fill 32");
        let err = store
            .book("dgx", "e", 1, &ROOM_32, NOW)
            .expect_err("33rd GB must fail");
        let refusal = err.refusal().expect("refusal");
        assert_eq!(refusal.code, "gpu_memory_not_available");
        assert_eq!(refusal.free_gb, Some(0));
        assert_eq!(store.booked_gb("dgx").expect("still 32"), 32);
    }

    #[test]
    fn helper_too_old_unknown_memory_move_and_release() {
        let store = setup();
        let old = GpuRoom {
            announces_limit: false,
            total_gb: Some(32),
            booked_gb: 0,
        };
        let err = store.book("dgx", "a", 1, &old, NOW).unwrap_err();
        assert_eq!(err.refusal().unwrap().code, "helper_too_old");

        let unknown = GpuRoom {
            announces_limit: true,
            total_gb: None,
            booked_gb: 0,
        };
        let err2 = store.book("dgx", "a", 1, &unknown, NOW).unwrap_err();
        assert_eq!(err2.refusal().unwrap().code, "gpu_memory_unknown");

        store
            .book("dgx", "rc-1", 8, &ROOM_32, NOW)
            .expect("book rc-1");
        store
            .move_booking("dgx", "rc-1", "wl-1")
            .expect("move to wl-1");
        assert_eq!(
            store.bookings("dgx").expect("moved"),
            HashMap::from([("wl-1".to_owned(), 8)])
        );

        store.release("dgx", "wl-1").expect("release wl-1");
        assert_eq!(store.booked_gb("dgx").expect("freed"), 0);

        store.book("dgx", "x", 8, &ROOM_32, NOW).expect("rebook");
        store
            .book("other", "y", 8, &ROOM_32, NOW)
            .expect("book other");
        store.release_machine("dgx").expect("release machine");
        assert_eq!(store.booked_gb("dgx").expect("0"), 0);
        assert_eq!(store.booked_gb("other").expect("8"), 8);
    }

    #[test]
    fn concurrent_requests_for_last_free_gb_have_exactly_one_winner() {
        let store = setup();
        store.book("dgx", "a", 31, &ROOM_32, NOW).expect("book 31");
        let wins = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for index in 0..8 {
            let s = store.clone();
            let w = Arc::clone(&wins);
            handles.push(thread::spawn(move || {
                if s.book("dgx", &format!("racer-{index}"), 1, &ROOM_32, NOW)
                    .is_ok()
                {
                    w.fetch_add(1, Ordering::SeqCst);
                }
            }));
        }
        for h in handles {
            h.join().expect("join thread");
        }
        assert_eq!(wins.load(Ordering::SeqCst), 1);
        assert_eq!(store.booked_gb("dgx").expect("32"), 32);
    }
}
