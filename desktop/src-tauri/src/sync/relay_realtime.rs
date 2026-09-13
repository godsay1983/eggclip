//! Ephemeral receive eligibility. Restart always re-establishes a catch-up baseline.
//! Arrival order or a sender timestamp alone never grants clipboard-write permission.
use crate::relay::objects::ObjectHeader;
use std::collections::BTreeMap;

const WINDOW_MS: u64 = 60_000;
type Order = (u64, String, u64, String);
pub fn order(h: &ObjectHeader) -> Order {
    (
        h.created_at,
        h.device_id.clone(),
        h.revision,
        h.object_id.clone(),
    )
}

#[derive(Default)]
pub struct Realtime {
    epoch: u64,
    scope: String,
    online: bool,
    last_success: u64,
    previous_start: u64,
    last_sequence: Option<u64>,
    local_floor: u64,
    applied: Option<Order>,
}
pub struct Pass {
    epoch: u64,
    live: bool,
    started: u64,
    wall: u64,
    floor: u64,
    sequence: Option<u64>,
    cursors: BTreeMap<String, u64>,
}
impl Pass {
    pub fn eligible(&self, h: &ObjectHeader, wall: u64) -> bool {
        self.live
            && h.revision > self.cursors.get(&h.device_id).copied().unwrap_or(0)
            && h.created_at >= self.floor
            && h.created_at <= wall
            && wall.saturating_sub(h.created_at) <= WINDOW_MS
            && h.expires_at > wall
    }
    pub fn sequence(&self) -> Option<u64> {
        self.sequence
    }
}
impl Realtime {
    pub fn current(&self, pass: &Pass) -> bool {
        pass.epoch == self.epoch
    }
    pub fn reset(&mut self) {
        self.online = false;
        self.epoch = self.epoch.wrapping_add(1);
    }
    pub fn begin(
        &mut self,
        scope: String,
        monotonic: u64,
        wall: u64,
        sequence: Option<u64>,
        cursors: BTreeMap<String, u64>,
    ) -> Pass {
        if self.scope != scope {
            *self = Self {
                scope,
                epoch: self.epoch.wrapping_add(1),
                ..Self::default()
            };
        }
        if self.last_sequence != sequence {
            self.local_floor = wall;
        }
        Pass {
            epoch: self.epoch,
            live: self.online
                && monotonic.saturating_sub(self.last_success) <= WINDOW_MS
                && wall >= self.previous_start,
            started: monotonic,
            wall,
            sequence,
            cursors,
            floor: self.previous_start.max(self.local_floor),
        }
    }
    // Only a complete, error-free pass establishes/maintains the live baseline.
    // An eight-item partial page cannot accidentally promote the rest of a backlog.
    pub fn finish(
        &mut self,
        pass: &Pass,
        events: &[ObjectHeader],
        complete: bool,
        monotonic: u64,
        wall: u64,
        sequence: Option<u64>,
    ) -> Option<usize> {
        if !self.current(pass) {
            return None;
        }
        let stable = sequence.is_some() && sequence == pass.sequence;
        if !stable {
            self.local_floor = wall;
        }
        let timely = wall >= pass.wall && monotonic.saturating_sub(pass.started) <= WINDOW_MS;
        self.online = complete && timely;
        self.last_sequence = sequence;
        if !self.online {
            return None;
        }
        self.last_success = monotonic;
        self.previous_start = pass.wall;
        if !pass.live || !stable {
            return None;
        }
        events
            .iter()
            .enumerate()
            .filter(|(_, h)| {
                pass.eligible(h, wall)
                    && self
                        .applied
                        .as_ref()
                        .is_none_or(|previous| order(h) > *previous)
            })
            .max_by_key(|(_, h)| order(h))
            .map(|(index, _)| index)
    }
    pub fn applied(&mut self, header: &ObjectHeader, sequence: Option<u64>) {
        self.applied = Some(order(header));
        self.last_sequence = sequence;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn h(seq: u64, time: u64) -> ObjectHeader {
        ObjectHeader {
            relay_version: 1,
            kind: "event".into(),
            space_id: "space".into(),
            key_version: 1,
            device_id: "peer".into(),
            object_id: format!("event-{seq}"),
            revision: seq,
            created_at: time,
            expires_at: time + 86400000,
        }
    }
    fn start(r: &mut Realtime, time: u64, sequence: u64, seen: u64) -> Pass {
        r.begin(
            "scope".into(),
            time,
            time,
            Some(sequence),
            BTreeMap::from([("peer".into(), seen)]),
        )
    }
    fn online() -> Realtime {
        let mut r = Realtime::default();
        let p = start(&mut r, 100_000, 1, 0);
        assert_eq!(
            r.finish(&p, &[h(1, 100_000)], true, 100_001, 100_001, Some(1)),
            None
        );
        r
    }
    #[test]
    fn startup_and_partial_pages_are_history_only_then_live_uses_new_cursor() {
        let mut r = Realtime::default();
        let p = start(&mut r, 100_000, 1, 0);
        assert_eq!(
            r.finish(&p, &[h(1, 100_000)], false, 100_001, 100_001, Some(1)),
            None
        );
        let p = start(&mut r, 102_000, 1, 1);
        assert_eq!(
            r.finish(&p, &[h(2, 102_000)], true, 102_001, 102_001, Some(1)),
            None
        );
        let p = start(&mut r, 104_000, 1, 2);
        assert_eq!(
            r.finish(
                &p,
                &[h(2, 104_000), h(3, 103_000)],
                true,
                104_001,
                104_001,
                Some(1)
            ),
            Some(1)
        );
    }
    #[test]
    fn restart_errors_long_gaps_clock_rollback_and_scope_change_reset_live() {
        for scenario in 0..5 {
            let mut r = online();
            if scenario == 0 {
                r = Realtime::default();
            }
            if scenario == 1 {
                r.reset();
            }
            let time = if scenario == 2 {
                180_000
            } else if scenario == 3 {
                90_000
            } else {
                102_000
            };
            let p = if scenario == 4 {
                r.begin("other-target".into(), time, time, Some(1), BTreeMap::new())
            } else {
                start(&mut r, time, 1, 1)
            };
            assert_eq!(
                r.finish(&p, &[h(2, time)], true, time + 1, time + 1, Some(1)),
                None
            );
        }
    }
    #[test]
    fn local_copy_before_or_during_download_blocks_older_remote_events() {
        let mut r = online();
        let p = start(&mut r, 102_000, 2, 1);
        assert_eq!(
            r.finish(&p, &[h(2, 101_000)], true, 102_001, 102_001, Some(2)),
            None
        );
        let p = start(&mut r, 104_000, 2, 2);
        assert_eq!(
            r.finish(&p, &[h(3, 103_000)], true, 104_001, 104_001, Some(3)),
            None
        );
        let p = start(&mut r, 106_000, 3, 3);
        assert_eq!(
            r.finish(&p, &[h(4, 103_500)], true, 106_001, 106_001, Some(3)),
            None
        );
        let p = start(&mut r, 108_000, 3, 4);
        assert_eq!(
            r.finish(&p, &[h(5, 107_000)], true, 108_001, 108_001, Some(3)),
            Some(0)
        );
    }
    #[test]
    fn chooses_newest_not_arrival_order_and_never_reapplies_older_or_future_content() {
        let mut r = online();
        let p = start(&mut r, 102_000, 1, 1);
        let newer = h(3, 101_900);
        assert_eq!(
            r.finish(
                &p,
                &[newer.clone(), h(2, 101_000), h(4, 200_000)],
                true,
                102_001,
                102_001,
                Some(1)
            ),
            Some(0)
        );
        r.applied(&newer, Some(2));
        let p = start(&mut r, 104_000, 2, 3);
        assert_eq!(
            r.finish(&p, &[h(5, 101_800)], true, 104_001, 104_001, Some(2)),
            None
        );
    }
    #[test]
    fn unknown_os_sequence_and_slow_or_failed_passes_never_write() {
        let mut r = online();
        let p = start(&mut r, 102_000, 1, 1);
        assert_eq!(
            r.finish(&p, &[h(2, 101_000)], true, 170_000, 170_000, Some(1)),
            None
        );
        let mut r = online();
        let p = start(&mut r, 102_000, 1, 1);
        assert_eq!(
            r.finish(&p, &[h(2, 101_000)], false, 102_001, 102_001, Some(1)),
            None
        );
        let mut r = online();
        let p = r.begin("scope".into(), 102_000, 102_000, None, BTreeMap::new());
        assert_eq!(
            r.finish(&p, &[h(2, 101_000)], true, 102_001, 102_001, None),
            None
        );
    }
    #[test]
    fn reset_while_a_pass_is_inflight_invalidates_its_candidate() {
        let mut r = online();
        let p = start(&mut r, 102_000, 1, 1);
        r.reset();
        assert_eq!(
            r.finish(&p, &[h(2, 101_000)], true, 102_001, 102_001, Some(1)),
            None
        );
        let p = start(&mut r, 104_000, 1, 2);
        assert_eq!(
            r.finish(&p, &[h(3, 103_000)], true, 104_001, 104_001, Some(1)),
            None
        );
    }
}
