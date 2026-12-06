//! Paginated `events_page` (`UNION ALL` over `events` and `failed_slots` + `LIKE ? ESCAPE '!'`) for `SecurityStore`.

use rusqlite::params;

use super::ingest::SecurityStore;
use super::models::{SecurityEventType, SecurityQuery, SecurityStoreError, SecurityTime};
use super::replies::{SecurityEventRow, SecurityEventsReply};

const LIKE_ESCAPE_CHAR: char = '!';

/// Escapes `%`, `_`, and `!` with `!` for `LIKE ? ESCAPE '!'` (`SecurityStore.escaped`).
pub fn escape_like_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for ch in text.chars() {
        if matches!(ch, '%' | '_' | '!') {
            out.push(LIKE_ESCAPE_CHAR);
        }
        out.push(ch);
    }
    out
}

impl SecurityStore {
    /// Paginated `UNION ALL` query over `events` and `failed_slots` (`SecurityStore.eventsPage`).
    /// Escapes `%`, `_`, `!` with `LIKE ? ESCAPE '!'`, orders `time DESC, id DESC`, caps `page_size <= 100`.
    pub fn events_page(
        &self,
        query: &SecurityQuery,
        now_secs: i64,
    ) -> Result<SecurityEventsReply, SecurityStoreError> {
        let start_text = SecurityTime::text(query.range.start_secs(now_secs));
        let window = query.range.window(now_secs);
        let (win_kind, win_slot) = window.bound();
        let machine = query.machine.as_str();
        let type_str = query.event_type.map(SecurityEventType::as_str).unwrap_or("");
        let asked = query.text.as_str();
        let like_pat = if asked.is_empty() {
            String::new()
        } else {
            format!("%{}%", escape_like_pattern(asked))
        };
        let page_size = query.clamped_page_size();
        let offset = query.offset();

        let conn = self.conn.lock();
        let total: i64 = conn.query_row(
            "SELECT COUNT(*) FROM (
               SELECT 1 FROM events
               WHERE time >= ?1 AND (?2 = '' OR machine = ?2) AND (?3 = '' OR type = ?3)
                 AND (?4 = '' OR user LIKE ?5 ESCAPE '!' OR address LIKE ?5 ESCAPE '!')
               UNION ALL
               SELECT 1 FROM failed_slots
               WHERE kind = ?6 AND slot >= ?7 AND (?2 = '' OR machine = ?2) AND (?3 = '' OR ?3 = 'failed_login')
                 AND (?4 = '' OR user LIKE ?5 ESCAPE '!' OR address LIKE ?5 ESCAPE '!')
             )",
            params![start_text, machine, type_str, asked, like_pat, win_kind, win_slot],
            |row| row.get(0),
        )?;

        let mut stmt = conn.prepare(
            "SELECT id, time, machine, type, user, address, detail, method, count FROM (
               SELECT 'e' || id AS id, time, machine, type, user, address, detail, method, count
               FROM events
               WHERE time >= ?1 AND (?2 = '' OR machine = ?2) AND (?3 = '' OR type = ?3)
                 AND (?4 = '' OR user LIKE ?5 ESCAPE '!' OR address LIKE ?5 ESCAPE '!')
               UNION ALL
               SELECT id, last_seen AS time, machine, 'failed_login' AS type,
                      NULLIF(user, '') AS user, NULLIF(address, '') AS address,
                      NULL AS detail, NULL AS method, count
               FROM failed_slots
               WHERE kind = ?6 AND slot >= ?7 AND (?2 = '' OR machine = ?2) AND (?3 = '' OR ?3 = 'failed_login')
                 AND (?4 = '' OR user LIKE ?5 ESCAPE '!' OR address LIKE ?5 ESCAPE '!')
             ) ORDER BY time DESC, id DESC LIMIT ?8 OFFSET ?9",
        )?;

        let failed_raw = SecurityEventType::FailedLogin.as_str();
        let events = stmt
            .query_map(
                params![
                    start_text,
                    machine,
                    type_str,
                    asked,
                    like_pat,
                    win_kind,
                    win_slot,
                    page_size as i64,
                    offset as i64,
                ],
                |row| {
                    let event_type: String = row.get("type")?;
                    let count: Option<i64> = if event_type == failed_raw {
                        row.get("count")?
                    } else {
                        None
                    };
                    Ok(SecurityEventRow {
                        id: row.get("id")?,
                        time: row.get("time")?,
                        machine: row.get("machine")?,
                        event_type,
                        user: row.get("user")?,
                        address: row.get("address")?,
                        detail: row.get("detail")?,
                        method: row.get("method")?,
                        count,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(SecurityEventsReply {
            events,
            total: total.max(0) as usize,
            page: query.page.max(1),
            page_size,
        })
    }
}
