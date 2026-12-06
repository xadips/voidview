//! Pure decisions for a kiosk look, independent of capture, clocks and OCR.

pub const SETTLE_LOOKS: u32 = 2;
pub const UNMEASURED_READ_LOOKS: u32 = 3;
pub const ABSENT_READS: u32 = 3;
pub const MOTION_PRESENCE_INTERVAL: u32 = 4;
const STILL_ROWS: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookDecision {
    Motion { rows: i32, inspect_presence: bool },
    Settling,
    Unmeasured,
    Read,
}

#[derive(Debug, Default)]
pub struct LookPolicy {
    pub still_looks: u32,
    pub unmeasured_looks: u32,
    pub absent_reads: u32,
    pub motion_presence_looks: u32,
    pub read_hash: Option<u64>,
}

impl LookPolicy {
    pub fn advance(&mut self, delta: Option<i32>) -> LookDecision {
        match delta {
            Some(rows) if rows.unsigned_abs() > STILL_ROWS => {
                self.still_looks = 0;
                self.unmeasured_looks = 0;
                let inspect_presence = if self.read_hash.is_some() {
                    self.motion_presence_looks += 1;
                    if self.motion_presence_looks >= MOTION_PRESENCE_INTERVAL {
                        self.motion_presence_looks = 0;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                LookDecision::Motion {
                    rows,
                    inspect_presence,
                }
            }
            Some(_) => {
                self.unmeasured_looks = 0;
                self.still_looks = self.still_looks.saturating_add(1);
                if self.still_looks < SETTLE_LOOKS {
                    LookDecision::Settling
                } else {
                    LookDecision::Read
                }
            }
            None => {
                self.unmeasured_looks = self.unmeasured_looks.saturating_add(1);
                if self.unmeasured_looks < UNMEASURED_READ_LOOKS {
                    LookDecision::Unmeasured
                } else {
                    LookDecision::Read
                }
            }
        }
    }

    pub fn reusable(&mut self, measured: bool, hash: u64) -> bool {
        if measured && self.read_hash == Some(hash) {
            self.absent_reads = 0;
            true
        } else {
            false
        }
    }

    pub fn missed(&mut self) -> bool {
        self.absent_reads = self.absent_reads.saturating_add(1);
        let absent = self.absent_reads == ABSENT_READS;
        if absent {
            self.read_hash = None;
        }
        absent
    }

    pub fn read_succeeded(&mut self, hash: u64) {
        self.absent_reads = 0;
        self.motion_presence_looks = 0;
        self.read_hash = Some(hash);
        self.still_looks = 0;
        self.unmeasured_looks = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settling_unmeasured_motion_and_hash_skip_are_independent() {
        let mut policy = LookPolicy::default();
        assert_eq!(policy.advance(Some(0)), LookDecision::Settling);
        assert_eq!(policy.advance(Some(0)), LookDecision::Read);
        policy.read_succeeded(7);
        assert!(policy.reusable(true, 7));
        assert!(!policy.reusable(false, 7));
        assert!(!policy.reusable(true, 8));
        for _ in 0..UNMEASURED_READ_LOOKS - 1 {
            assert_eq!(policy.advance(None), LookDecision::Unmeasured);
        }
        assert_eq!(policy.advance(None), LookDecision::Read);
        for _ in 0..MOTION_PRESENCE_INTERVAL - 1 {
            assert_eq!(
                policy.advance(Some(10)),
                LookDecision::Motion {
                    rows: 10,
                    inspect_presence: false
                }
            );
        }
        assert_eq!(
            policy.advance(Some(10)),
            LookDecision::Motion {
                rows: 10,
                inspect_presence: true
            }
        );
        assert_eq!(policy.advance(Some(0)), LookDecision::Settling);
    }

    #[test]
    fn repeated_absence_invalidates_the_read() {
        let mut policy = LookPolicy::default();
        policy.read_succeeded(9);
        for _ in 0..ABSENT_READS - 1 {
            assert!(!policy.missed());
        }
        assert!(policy.missed());
        assert!(!policy.reusable(true, 9));
    }
}
