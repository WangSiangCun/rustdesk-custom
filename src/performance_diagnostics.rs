use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum VideoStage {
    MessagesReceived,
    EncodedSubframesReceived,
    KeyMessagesReceived,
    DeltaEnqueued,
    KeyMpscEnqueued,
    DeltaDequeued,
    KeyMpscDequeued,
    QueueFullDropped,
    RecoveryDropped,
    ChannelSendFailed,
    EmptyQueueWake,
    DiscardedBeforeDecode,
    DecodeCalls,
    DecodeReadyMessages,
    DecodeNoOutput,
    DecodeErrors,
    RealFrameCallbacks,
    RgbaHandoffCalls,
    TextureHandoffCalls,
}

const VIDEO_COUNTER_NAMES: [&str; 19] = [
    "messages_received",
    "encoded_subframes_received",
    "key_messages_received",
    "delta_enqueued",
    "key_mpsc_enqueued",
    "delta_dequeued",
    "key_mpsc_dequeued",
    "queue_full_dropped",
    "recovery_dropped",
    "channel_send_failed",
    "empty_queue_wake",
    "discarded_before_decode",
    "decode_calls",
    "decode_ready_messages",
    "decode_no_output",
    "decode_errors",
    "real_frame_callbacks",
    "rgba_handoff_calls",
    "texture_handoff_calls",
];

// Metadata travels with its message; a parallel timestamp queue can race a pop.
pub(crate) struct ObservedFrame<T> {
    pub(crate) frame: T,
    pub(crate) enqueued_at: Instant,
    pub(crate) keyframe: bool,
}

impl<T> ObservedFrame<T> {
    pub(crate) fn new(frame: T, keyframe: bool) -> Self {
        Self {
            frame,
            enqueued_at: Instant::now(),
            keyframe,
        }
    }
}

pub(crate) struct VideoDiagnostics {
    started_at: Instant,
    counters: [AtomicU64; VIDEO_COUNTER_NAMES.len()],
    delta_age: AgeSamples,
    key_mpsc_age: AgeSamples,
}

impl Default for VideoDiagnostics {
    fn default() -> Self {
        Self {
            started_at: Instant::now(),
            counters: std::array::from_fn(|_| AtomicU64::new(0)),
            delta_age: AgeSamples::default(),
            key_mpsc_age: AgeSamples::default(),
        }
    }
}

impl VideoDiagnostics {
    pub(crate) fn elapsed_us(&self) -> u64 {
        duration_us(self.started_at.elapsed())
    }

    pub(crate) fn record(&self, stage: VideoStage) {
        self.counters[stage as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn received(&self, encoded_subframes: usize, keyframe: bool) {
        self.record(VideoStage::MessagesReceived);
        self.counters[VideoStage::EncodedSubframesReceived as usize]
            .fetch_add(encoded_subframes as u64, Ordering::Relaxed);
        if keyframe {
            self.record(VideoStage::KeyMessagesReceived);
        }
    }

    pub(crate) fn dequeued<T>(&self, frame: &ObservedFrame<T>, now: Instant) {
        let age = now.saturating_duration_since(frame.enqueued_at);
        if frame.keyframe {
            self.record(VideoStage::KeyMpscDequeued);
            self.key_mpsc_age.record(age);
        } else {
            self.record(VideoStage::DeltaDequeued);
            self.delta_age.record(age);
        }
    }

    // Cumulative, approximate cross-counter snapshots; never a control input.
    pub(crate) fn counters(&self) -> [(&'static str, u64); VIDEO_COUNTER_NAMES.len()] {
        std::array::from_fn(|i| {
            (
                VIDEO_COUNTER_NAMES[i],
                self.counters[i].load(Ordering::Relaxed),
            )
        })
    }

    pub(crate) fn ages(&self) -> [AgeSummary; 2] {
        [self.delta_age.summary(), self.key_mpsc_age.summary()]
    }
}

#[derive(Default)]
struct AgeSamples {
    count: AtomicU64,
    total_us: AtomicU64,
    max_us: AtomicU64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AgeSummary {
    pub(crate) samples: u64,
    pub(crate) total_us: u64,
    pub(crate) max_us: u64,
}

impl AgeSamples {
    fn record(&self, age: Duration) {
        let us = duration_us(age);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.total_us.fetch_add(us, Ordering::Relaxed);
        self.max_us.fetch_max(us, Ordering::Relaxed);
    }

    fn summary(&self) -> AgeSummary {
        AgeSummary {
            samples: self.count.load(Ordering::Relaxed),
            total_us: self.total_us.load(Ordering::Relaxed),
            max_us: self.max_us.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ConnectionSummary {
    pub(crate) outcome: &'static str,
    pub(crate) total_wait_us: u64,
    pub(crate) transport_ready_us: Option<u64>,
    pub(crate) peer_info_us: Option<u64>,
}

pub(crate) struct ConnectionRound {
    started_at: Instant,
    transport_ready_us: Option<u64>,
    peer_info_us: Option<u64>,
    finished: bool,
}

impl ConnectionRound {
    pub(crate) fn new(started_at: Instant) -> Self {
        Self {
            started_at,
            transport_ready_us: None,
            peer_info_us: None,
            finished: false,
        }
    }

    pub(crate) fn transport_ready(&mut self, now: Instant) {
        if self.transport_ready_us.is_none() {
            self.transport_ready_us = Some(self.elapsed_us(now));
        }
    }

    pub(crate) fn peer_info(&mut self, now: Instant) {
        if self.peer_info_us.is_none() {
            self.peer_info_us = Some(self.elapsed_us(now));
        }
    }

    pub(crate) fn finish(
        &mut self,
        outcome: &'static str,
        now: Instant,
    ) -> Option<ConnectionSummary> {
        if self.finished {
            return None;
        }
        self.finished = true;
        Some(ConnectionSummary {
            outcome,
            total_wait_us: self.elapsed_us(now),
            transport_ready_us: self.transport_ready_us,
            peer_info_us: self.peer_info_us,
        })
    }

    fn elapsed_us(&self, now: Instant) -> u64 {
        duration_us(now.saturating_duration_since(self.started_at))
    }
}

fn duration_us(duration: Duration) -> u64 {
    duration.as_micros().min(u64::MAX as u128) as u64
}

#[derive(Debug, Default)]
pub(crate) struct CaptureDiagnostics {
    pub(crate) capture_calls: u64,
    pub(crate) valid_capture_frames: u64,
    pub(crate) capture_would_block: u64,
    pub(crate) capture_errors: u64,
    pub(crate) fetch_wait_calls: u64,
    pub(crate) fetch_wait_us: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn messages_subframes_empty_wakes_and_discard_are_not_decoded_frames() {
        let d = VideoDiagnostics::default();
        d.received(3, false);
        d.received(2, true);
        d.record(VideoStage::DeltaEnqueued);
        d.record(VideoStage::KeyMpscEnqueued);
        let now = Instant::now();
        let delta = ObservedFrame {
            frame: 7,
            keyframe: false,
            enqueued_at: now,
        };
        let key = ObservedFrame {
            frame: 8,
            keyframe: true,
            enqueued_at: now,
        };
        let (tx, rx) = mpsc::channel();
        tx.send(Box::new(key)).unwrap();
        let key = rx.recv().unwrap();
        assert_eq!(key.frame, 8);
        d.dequeued(&key, now + Duration::from_millis(250));
        d.record(VideoStage::DecodeCalls);
        d.record(VideoStage::DecodeReadyMessages);
        d.record(VideoStage::RealFrameCallbacks);
        d.record(VideoStage::RgbaHandoffCalls);
        d.dequeued(&delta, now + Duration::from_millis(10));
        d.record(VideoStage::DiscardedBeforeDecode);
        d.record(VideoStage::EmptyQueueWake);
        d.received(1, false);
        d.record(VideoStage::QueueFullDropped);
        d.received(1, false);
        d.record(VideoStage::RecoveryDropped);
        let counters: std::collections::HashMap<_, _> = d.counters().into_iter().collect();
        for (name, expected) in [
            ("messages_received", 4),
            ("encoded_subframes_received", 7),
            ("delta_dequeued", 1),
            ("key_mpsc_dequeued", 1),
            ("discarded_before_decode", 1),
            ("empty_queue_wake", 1),
            ("queue_full_dropped", 1),
            ("recovery_dropped", 1),
            ("decode_calls", 1),
            ("decode_ready_messages", 1),
            ("real_frame_callbacks", 1),
            ("rgba_handoff_calls", 1),
            ("texture_handoff_calls", 0),
        ] {
            assert_eq!(counters[name], expected, "{name}");
        }
        assert_eq!(
            d.ages(),
            [
                AgeSummary {
                    samples: 1,
                    total_us: 10_000,
                    max_us: 10_000
                },
                AgeSummary {
                    samples: 1,
                    total_us: 250_000,
                    max_us: 250_000
                },
            ]
        );
    }

    #[test]
    fn connection_wait_includes_failed_attempts_without_summing_parallel_phases() {
        let start = Instant::now();
        // A failed attempt ended at 300ms, then overlapping stages led to transport at 900ms.
        let mut round = ConnectionRound::new(start);
        round.transport_ready(start + Duration::from_millis(900));
        round.peer_info(start + Duration::from_millis(1200));
        round.peer_info(start + Duration::from_millis(1300));
        assert_eq!(
            round.finish("first_video_message", start + Duration::from_millis(1500)),
            Some(ConnectionSummary {
                outcome: "first_video_message",
                total_wait_us: 1_500_000,
                transport_ready_us: Some(900_000),
                peer_info_us: Some(1_200_000),
            })
        );
        assert!(round
            .finish("failed_or_cancelled", start + Duration::from_secs(20))
            .is_none());
        let mut failed = ConnectionRound::new(start);
        assert_eq!(
            failed
                .finish("failed_or_cancelled", start + Duration::from_secs(2))
                .unwrap()
                .total_wait_us,
            2_000_000
        );
    }
}
