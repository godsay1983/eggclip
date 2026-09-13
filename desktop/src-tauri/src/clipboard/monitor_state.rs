//! A failed clipboard read must not consume the OS change notification.
pub(super) struct CaptureSequence {
    observed: Option<u64>,
    attempts_left: u8,
}
impl CaptureSequence {
    const ATTEMPTS: u8 = 40;
    pub(super) fn new(baseline: Option<u64>) -> Self {
        Self {
            observed: baseline,
            attempts_left: 0,
        }
    }
    pub(super) fn should_read(&mut self, sequence: Option<u64>) -> bool {
        let Some(sequence) = sequence else {
            return false;
        };
        if self.observed != Some(sequence) {
            self.observed = Some(sequence);
            self.attempts_left = Self::ATTEMPTS;
        }
        if self.attempts_left == 0 {
            return false;
        }
        self.attempts_left -= 1;
        true
    }
    pub(super) fn consumed(&mut self) {
        self.attempts_left = 0;
    }
    pub(super) fn exhausted(&self) -> bool {
        self.attempts_left == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retries_a_busy_read_without_a_second_os_notification() {
        let mut state = CaptureSequence::new(Some(1));
        assert!(!state.should_read(Some(1)));
        // The sole WM_CLIPBOARDUPDATE arrives while the copy owner still holds the clipboard.
        assert!(state.should_read(Some(2)));
        assert!(state.should_read(Some(2)));
        assert!(state.should_read(Some(2)));
        state.consumed();
        assert!(!state.should_read(Some(2)));
    }
    #[test]
    fn sequence_change_recovers_a_missing_notification_but_not_startup_content() {
        let mut state = CaptureSequence::new(Some(7));
        assert!(!state.should_read(Some(7)));
        assert!(!state.should_read(None));
        assert!(state.should_read(Some(8)));
        state.consumed();
        assert!(!state.should_read(Some(8)));
        assert!(state.should_read(Some(9)));
    }
    #[test]
    fn retries_are_bounded_and_a_new_copy_resets_the_budget() {
        let mut state = CaptureSequence::new(Some(1));
        for _ in 0..CaptureSequence::ATTEMPTS {
            assert!(state.should_read(Some(2)));
        }
        assert!(state.exhausted());
        assert!(!state.should_read(Some(2)));
        assert!(state.should_read(Some(3)));
        // Protected content and remote echoes are also consumed, not retried after a suppression TTL.
        state.consumed();
        assert!(!state.should_read(Some(3)));
    }
}
