//! Timing only. Polling never grants permission to read/write a clipboard.
#[derive(Default)]
pub struct Polling {
    failures: u32,
    idle: u32,
}
impl Polling {
    pub fn delay(&mut self, status: &str, changed: bool, jitter: u64) -> u64 {
        let base = match status {
            "synced" => {
                self.failures = 0;
                self.idle = if changed {
                    0
                } else {
                    self.idle.saturating_add(1)
                };
                if self.idle >= 3 {
                    30_000
                } else {
                    2_500
                }
            }
            "disabled" | "notJoined" | "paused" => {
                *self = Self::default();
                30_000
            }
            "busy" | "stale" | "membershipPending" | "keyUpdated" => 2_500,
            "keyPending" => 5_000,
            _ => {
                self.idle = 0;
                self.failures = (self.failures + 1).min(5);
                (5_000u64 << (self.failures - 1)).min(60_000)
            }
        };
        base + jitter.min(500)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    #[derive(Deserialize)]
    struct Step {
        status: String,
        changed: bool,
        jitter: u64,
        delay: u64,
    }
    #[test]
    fn matches_harmony_timing_vectors() {
        let scenarios: Vec<Vec<Step>> = serde_json::from_str(include_str!(
            "../../../../protocol/test-vectors/s3/polling.json"
        ))
        .expect("vectors");
        for steps in scenarios {
            let mut policy = Polling::default();
            for step in steps {
                assert_eq!(
                    policy.delay(&step.status, step.changed, step.jitter),
                    step.delay
                );
            }
        }
    }
}
