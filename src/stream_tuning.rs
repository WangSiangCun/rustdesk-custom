//! Stream policy: use measured decoder capacity, not incoming frames per second.
//! Arrival rate falls on a static desktop and is not evidence of a slow decoder.
use std::time::Duration;

// Legacy image-quality modes no longer override the requested frame limit.
pub(crate) fn profile_fps(high_rate: bool) -> usize {
    if high_rate {
        120
    } else {
        30
    }
}

// Older Desk versions persisted the implicit balanced default with every peer.
// A selected mode or custom slider values must win over new defaults.
pub(crate) fn inherits_stream_defaults(quality: &str, mode: Option<&str>) -> bool {
    matches!(quality, "" | "balanced") && mode.unwrap_or_default().is_empty()
}

pub(crate) fn decode_limit(capacity: usize, requested: usize) -> usize {
    (capacity.saturating_mul(9) / 10).clamp(1, requested.clamp(1, 120))
}

/// A queue of 4 frames at 15 fps is very different from 4 at 120 fps.
pub(crate) fn queue_ms(depth: usize, capacity: usize) -> usize {
    depth.saturating_mul(1000) / capacity.max(1)
}

#[derive(Default)]
pub(crate) struct Feedback {
    clear: u8,
    busy: u8,
}

impl Feedback {
    /// Called once per second. Saturation on any display wins; recovery needs all active
    /// displays to drain. Never increase a limit in response to a backlog.
    pub(crate) fn next(
        &mut self,
        previous: Option<usize>,
        limit: usize,
        backlog_ms: usize,
    ) -> Option<usize> {
        let limit = limit.clamp(1, 120);
        let Some(old) = previous else {
            *self = Self::default();
            return Some(if backlog_ms >= 250 {
                (limit * 3 / 4).max(1)
            } else {
                limit
            });
        };
        self.clear = if backlog_ms <= 24 {
            self.clear.saturating_add(1)
        } else {
            0
        };
        self.busy = if backlog_ms >= 80 {
            self.busy.saturating_add(1)
        } else {
            0
        };
        let target = if backlog_ms >= 250 {
            (limit.min(old) * 3 / 4).max(1)
        } else if self.busy >= 2 {
            limit.min((old * 9 / 10).max(1))
        } else if self.clear >= 2 && limit > old {
            limit.min(old + (old / 2).max(3))
        } else {
            return None;
        };
        if target != old {
            self.clear = 0;
            self.busy = 0;
            Some(target)
        } else {
            None
        }
    }
}

/// Decode references in order. Only skip redundant presentation work, never encoded frames.
pub(crate) fn present(depth: usize, elapsed: Duration) -> bool {
    depth < 2 || elapsed >= Duration::from_millis(32)
}

/// Only suggest an advertised mode for a failed downsize. Avoid orientation changes,
/// upscaling, extreme aspect changes and surprise switches to tiny display modes.
#[cfg(any(windows, test))]
pub(crate) fn fallback_mode(
    current: (i32, i32),
    requested: (i32, i32),
    modes: impl Iterator<Item = (i32, i32)>,
) -> Option<(i32, i32)> {
    let (w, h) = requested;
    if !(480..=16384).contains(&w)
        || !(480..=16384).contains(&h)
        || w > current.0
        || h > current.1
        || current == requested
    {
        return None;
    }
    modes
        .filter(|&(x, y)| {
            x >= w * 2 / 3
                && y >= h * 2 / 3
                && x <= w
                && y <= h
                && (x, y) != requested
                && (x >= y) == (w >= h)
                && (x * h - y * w).abs() <= w * y / 6
        })
        .max_by_key(|&(x, y)| (x * y, x))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_peer_preferences_survive_default_changes() {
        assert!(inherits_stream_defaults("balanced", None));
        assert!(inherits_stream_defaults("", Some("")));
        assert!(!inherits_stream_defaults("balanced", Some("smart")));
        for quality in ["custom", "low", "best"] {
            assert!(!inherits_stream_defaults(quality, None));
        }
    }
    #[test]
    fn profiles_respect_transport_policy() {
        assert_eq!(profile_fps(true), 120);
        assert_eq!(profile_fps(false), 30);
    }
    #[test]
    fn no_relay_penalty_or_static_desktop_feedback_loop() {
        assert_eq!(decode_limit(23, 60), 20);
        assert_eq!(decode_limit(80, 60), 60);
        assert_eq!(decode_limit(80, 1), 1);
        let mut f = Feedback::default();
        assert_eq!(f.next(None, 60, 0), Some(60));
        assert_eq!(f.next(Some(60), 25, 100), None);
        assert_eq!(f.next(Some(60), 25, 0), None);
        assert_eq!(f.next(Some(60), 40, 100), None);
        assert_eq!(f.next(Some(60), 40, 100), Some(40));
        assert_eq!(f.next(Some(40), 60, 0), None);
        assert_eq!(f.next(Some(40), 60, 0), Some(60));
        assert_eq!(f.next(Some(60), 40, 300), Some(30));
        assert_eq!(f.next(Some(30), 40, 300), Some(22));
        assert_eq!(f.next(Some(22), 60, 95), None);
        assert_eq!(f.next(Some(22), 60, 95), Some(19));
        assert_eq!(f.next(Some(1), 60, 300), None);
        assert_eq!(f.next(None, 60, 300), Some(45));
    }
    #[test]
    fn presentation_is_bounded_and_last_frame_is_visible() {
        assert_eq!(queue_ms(4, 16), 250);
        assert_eq!(queue_ms(4, 120), 33);
        assert!(present(0, Duration::ZERO));
        assert!(!present(3, Duration::from_millis(5)));
        assert!(present(3, Duration::from_millis(32)));
    }
    #[test]
    fn gameviewer_fallback_stays_within_requested_bounds() {
        let modes = [
            (3840, 2160),
            (1920, 1080),
            (1920, 1200),
            (3024, 1904),
            (2560, 1440),
            (1024, 768),
        ];
        let pick = |r| fallback_mode((3840, 2160), r, modes.iter().copied());
        assert_eq!(pick((2560, 1600)), Some((2560, 1440)));
        for bad in [
            (0, 0),
            (i32::MAX, 1),
            (2160, 3840),
            (3840, 2160),
            (3840, 2400),
            (1200, 500),
        ] {
            assert_eq!(pick(bad), None);
        }
    }
}
