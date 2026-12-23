//! The dashboard's copy of the daemon's activity ring buffer, merged by `seq`.

use crate::api::{ActivityEvent, ActivityPage};

/// Same size as the daemon's ring buffer.
pub const CAPACITY: usize = 1000;

#[derive(Debug, Default)]
pub struct ActivityLog {
    /// Oldest first.
    pub events: Vec<ActivityEvent>,
    /// `None` until the first page arrives; then the cursor for `after=`.
    pub last_seq: Option<u64>,
}

impl ActivityLog {
    pub fn clear(&mut self) {
        self.events.clear();
        self.last_seq = None;
    }

    /// Appends events newer than what we hold. A `lastSeq` below ours means the daemon
    /// restarted and its counter began again, so the old events are dropped.
    pub fn merge(&mut self, page: ActivityPage) {
        if self.last_seq.is_some_and(|seen| page.last_seq < seen) {
            self.events.clear();
        }
        let newest = self.events.last().map_or(0, |e| e.seq);
        let mut fresh: Vec<ActivityEvent> = page.events.into_iter().filter(|e| e.seq > newest).collect();
        fresh.sort_by_key(|e| e.seq);
        fresh.dedup_by_key(|e| e.seq);
        self.events.extend(fresh);
        if self.events.len() > CAPACITY {
            self.events.drain(..self.events.len() - CAPACITY);
        }
        self.last_seq = Some(page.last_seq.max(self.events.last().map_or(0, |e| e.seq)));
    }

    /// Newest first, keeping events that match both filters (`None` matches all).
    pub fn filtered<'a>(&'a self, server: Option<&'a str>, kind: Option<&'a str>) -> impl Iterator<Item = &'a ActivityEvent> {
        self.events
            .iter()
            .rev()
            .filter(move |e| server.is_none_or(|s| e.server == s) && kind.is_none_or(|k| e.kind == k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(seq: u64, kind: &str, server: &str) -> ActivityEvent {
        ActivityEvent { seq, ts: seq * 1000, kind: kind.into(), server: server.into(), ..Default::default() }
    }

    fn page(seqs: &[u64], last_seq: u64) -> ActivityPage {
        ActivityPage { events: seqs.iter().map(|&s| ev(s, "call", "a")).collect(), last_seq }
    }

    fn seqs(log: &ActivityLog) -> Vec<u64> {
        log.events.iter().map(|e| e.seq).collect()
    }

    #[test]
    fn appends_new_events_and_skips_ones_already_seen() {
        let mut log = ActivityLog::default();
        log.merge(page(&[1, 2, 3], 3));
        log.merge(page(&[3, 4], 4));
        log.merge(page(&[], 4));
        assert_eq!(seqs(&log), [1, 2, 3, 4]);
        assert_eq!(log.last_seq, Some(4));
    }

    #[test]
    fn sorts_and_dedups_within_a_page() {
        let mut log = ActivityLog::default();
        log.merge(page(&[5, 3, 5, 4], 5));
        assert_eq!(seqs(&log), [3, 4, 5]);
    }

    #[test]
    fn empty_first_page_still_sets_the_cursor() {
        let mut log = ActivityLog::default();
        log.merge(page(&[], 17));
        assert!(log.events.is_empty());
        assert_eq!(log.last_seq, Some(17));
    }

    #[test]
    fn a_lower_last_seq_means_the_daemon_restarted() {
        let mut log = ActivityLog::default();
        log.merge(page(&[8, 9], 9));
        log.merge(page(&[1, 2], 2));
        assert_eq!(seqs(&log), [1, 2]);
        assert_eq!(log.last_seq, Some(2));
    }

    #[test]
    fn keeps_only_the_newest_capacity_events() {
        let mut log = ActivityLog::default();
        let all: Vec<u64> = (1..=CAPACITY as u64 + 5).collect();
        log.merge(page(&all, CAPACITY as u64 + 5));
        assert_eq!(log.events.len(), CAPACITY);
        assert_eq!(log.events[0].seq, 6);
    }

    #[test]
    fn filters_newest_first_by_server_and_type() {
        let mut log = ActivityLog::default();
        log.merge(ActivityPage { events: vec![ev(1, "call", "a"), ev(2, "error", "b"), ev(3, "call", "b")], last_seq: 3 });
        let pick = |s, k| log.filtered(s, k).map(|e| e.seq).collect::<Vec<_>>();
        assert_eq!(pick(None, None), [3, 2, 1]);
        assert_eq!(pick(Some("b"), None), [3, 2]);
        assert_eq!(pick(None, Some("call")), [3, 1]);
        assert_eq!(pick(Some("a"), Some("error")), Vec::<u64>::new());
    }
}
