#![no_std]

#[cfg(test)]
extern crate std;

pub const HOLD_DURATION_MS: u64 = 10_000;

pub struct BootHoldDetector {
    armed: bool,
    pressed_at_ms: Option<u64>,
    triggered: bool,
}

impl BootHoldDetector {
    pub const fn new() -> Self {
        Self {
            armed: false,
            pressed_at_ms: None,
            triggered: false,
        }
    }

    pub fn update(&mut self, now_ms: u64, pressed: bool) -> bool {
        if !pressed {
            self.armed = true;
            self.pressed_at_ms = None;
            self.triggered = false;
            return false;
        }

        if !self.armed || self.triggered {
            return false;
        }

        let pressed_at_ms = *self.pressed_at_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(pressed_at_ms) >= HOLD_DURATION_MS {
            self.triggered = true;
            true
        } else {
            false
        }
    }
}

impl Default for BootHoldDetector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::BootHoldDetector;
    use std::assert;

    #[test]
    fn requires_a_release_after_startup_before_arming() {
        let mut detector = BootHoldDetector::new();

        assert!(!detector.update(0, true));
        assert!(!detector.update(10_000, true));

        assert!(!detector.update(10_001, false));
        assert!(!detector.update(10_002, true));
        assert!(detector.update(20_002, true));
    }

    #[test]
    fn release_before_ten_seconds_cancels_the_hold() {
        let mut detector = BootHoldDetector::new();

        assert!(!detector.update(0, false));
        assert!(!detector.update(1, true));
        assert!(!detector.update(10_000, false));
        assert!(!detector.update(10_001, true));
        assert!(detector.update(20_001, true));
    }

    #[test]
    fn triggers_once_per_hold() {
        let mut detector = BootHoldDetector::new();

        assert!(!detector.update(0, false));
        assert!(!detector.update(1, true));
        assert!(detector.update(10_001, true));
        assert!(!detector.update(20_001, true));
        assert!(!detector.update(20_002, false));
        assert!(!detector.update(20_003, true));
    }
}
