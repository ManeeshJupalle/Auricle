//! Transcript ring (COPILOT_ARCHITECTURE §2.2): an in-memory rolling
//! window of final transcript segments, fed from the engine's existing
//! broadcast channel. Zero DB reads on the ask hot path; works with no
//! active session (the window is simply empty). Never persisted — the
//! ring lives and dies with the daemon process.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use crate::events::WsEvent;

/// One final segment as heard, stamped with wall-clock arrival time (the
/// window is "the last N minutes of real time", not transcript time).
#[derive(Debug, Clone)]
pub struct RingSegment {
    pub(crate) session: String,
    pub speaker: String,
    pub t_start_ms: u64,
    pub text: String,
    received_at: Instant,
}

impl RingSegment {
    #[cfg(test)]
    pub(crate) fn for_tests(
        t_start_ms: u64,
        speaker: &str,
        text: &str,
        received_at: Instant,
    ) -> RingSegment {
        RingSegment {
            session: String::new(),
            speaker: speaker.into(),
            t_start_ms,
            text: text.into(),
            received_at,
        }
    }
}

#[derive(Default)]
struct Window {
    segments: VecDeque<RingSegment>,
    /// Sessions deleted so far. The feeder runs behind the broadcast, so a
    /// final can still be on its way in when its session is deleted.
    purged: HashSet<String>,
}

pub struct TranscriptRing {
    window: Duration,
    inner: Mutex<Window>,
}

impl TranscriptRing {
    pub fn new(window_min: u64) -> Arc<TranscriptRing> {
        Arc::new(TranscriptRing {
            window: Duration::from_secs(window_min * 60),
            inner: Mutex::new(Window::default()),
        })
    }

    /// Subscribe to the engine's important lane and keep every `final`
    /// within the window. Lagging (>1024 events behind) loses finals for
    /// the ring exactly as it would for any other slow consumer; the loop
    /// keeps going.
    pub fn spawn_feeder(self: &Arc<Self>, mut rx: broadcast::Receiver<WsEvent>) {
        let ring = self.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(WsEvent::Final {
                        session,
                        speaker,
                        t_start_ms,
                        text,
                        ..
                    }) => ring.push_at(
                        RingSegment {
                            session,
                            speaker,
                            t_start_ms,
                            text,
                            received_at: Instant::now(),
                        },
                        Instant::now(),
                    ),
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// Segments currently inside the window, oldest first.
    pub fn snapshot(&self) -> Vec<RingSegment> {
        self.snapshot_at(Instant::now())
    }

    /// The newest `window_min` minutes of [`Self::snapshot`]: a shorter
    /// window than the ring's, never a longer one.
    pub fn snapshot_within(&self, window_min: u64) -> Vec<RingSegment> {
        self.snapshot_within_at(window_min, Instant::now())
    }

    fn snapshot_within_at(&self, window_min: u64, now: Instant) -> Vec<RingSegment> {
        let window = Duration::from_secs(window_min * 60);
        let mut segments = self.snapshot_at(now);
        segments.retain(|seg| now.duration_since(seg.received_at) <= window);
        segments
    }

    /// Forget a deleted session, including anything of it still to arrive.
    pub fn purge(&self, session: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.segments.retain(|seg| seg.session != session);
        inner.purged.insert(session.to_string());
    }

    fn push_at(&self, seg: RingSegment, now: Instant) {
        let mut inner = self.inner.lock().unwrap();
        if inner.purged.contains(&seg.session) {
            return;
        }
        inner.segments.push_back(seg);
        Self::prune(&mut inner.segments, self.window, now);
    }

    fn snapshot_at(&self, now: Instant) -> Vec<RingSegment> {
        let mut inner = self.inner.lock().unwrap();
        Self::prune(&mut inner.segments, self.window, now);
        inner.segments.iter().cloned().collect()
    }

    fn prune(segments: &mut VecDeque<RingSegment>, window: Duration, now: Instant) {
        while let Some(front) = segments.front() {
            if now.duration_since(front.received_at) > window {
                segments.pop_front();
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(text: &str, at: Instant) -> RingSegment {
        RingSegment {
            session: "s1".into(),
            speaker: "Them".into(),
            t_start_ms: 0,
            text: text.into(),
            received_at: at,
        }
    }

    #[test]
    fn window_keeps_only_the_last_n_minutes() {
        let ring = TranscriptRing::new(10);
        let t0 = Instant::now();
        ring.push_at(seg("first", t0), t0);
        ring.push_at(
            seg("mid", t0 + Duration::from_secs(300)),
            t0 + Duration::from_secs(300),
        );
        ring.push_at(
            seg("late", t0 + Duration::from_secs(660)),
            t0 + Duration::from_secs(660),
        );

        // At t0+11min: "first" (11 min old) is out; "mid" (6 min) and
        // "late" (30 s) remain, oldest first.
        let texts: Vec<_> = ring
            .snapshot_at(t0 + Duration::from_secs(660))
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert_eq!(texts, ["mid", "late"]);

        // 10 minutes later still: everything has aged out.
        assert!(ring.snapshot_at(t0 + Duration::from_secs(1_500)).is_empty());
    }

    #[test]
    fn a_shorter_window_takes_only_the_newest_minutes() {
        let ring = TranscriptRing::new(10);
        let t0 = Instant::now();
        for (text, secs) in [("old", 0), ("recent", 420), ("newest", 530)] {
            let at = t0 + Duration::from_secs(secs);
            ring.push_at(seg(text, at), at);
        }
        let now = t0 + Duration::from_secs(540);
        let texts = |window_min| -> Vec<String> {
            ring.snapshot_within_at(window_min, now)
                .into_iter()
                .map(|s| s.text)
                .collect()
        };
        // 2 minutes back from 9:00 is 7:00: "recent" at exactly 7:00 is in.
        assert_eq!(texts(2), ["recent", "newest"]);
        assert_eq!(texts(1), ["newest"]);
        // Never more than the ring holds.
        assert_eq!(texts(30), ["old", "recent", "newest"]);
    }

    #[test]
    fn boundary_segment_exactly_at_window_edge_survives() {
        let ring = TranscriptRing::new(10);
        let t0 = Instant::now();
        ring.push_at(seg("edge", t0), t0);
        // Exactly window-old is kept (strictly-older evicts).
        assert_eq!(ring.snapshot_at(t0 + Duration::from_secs(600)).len(), 1);
        assert!(ring.snapshot_at(t0 + Duration::from_secs(601)).is_empty());
    }

    fn texts(ring: &TranscriptRing) -> Vec<String> {
        ring.snapshot().into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn a_purge_takes_that_session_and_nothing_else() {
        let ring = TranscriptRing::new(10);
        let now = Instant::now();
        let other = RingSegment {
            session: "s2".into(),
            ..seg("keep", now)
        };
        ring.push_at(seg("gone", now), now);
        ring.push_at(other, now);
        ring.push_at(seg("gone too", now), now);

        ring.purge("s1");

        assert_eq!(texts(&ring), ["keep"]);
    }

    #[test]
    fn a_final_still_in_flight_cannot_bring_a_purged_session_back() {
        let ring = TranscriptRing::new(10);
        ring.purge("s1");

        let now = Instant::now();
        ring.push_at(seg("late", now), now);

        assert!(texts(&ring).is_empty());
    }

    #[test]
    fn empty_ring_is_a_valid_empty_window() {
        let ring = TranscriptRing::new(10);
        assert!(ring.snapshot().is_empty());
    }

    #[tokio::test]
    async fn feeder_captures_finals_and_ignores_everything_else() {
        let (tx, rx) = broadcast::channel(16);
        let ring = TranscriptRing::new(10);
        ring.spawn_feeder(rx);

        tx.send(WsEvent::SessionStarted {
            session: "s1".into(),
            title: "t".into(),
            stt_provider: "p".into(),
        })
        .unwrap();
        tx.send(WsEvent::Partial {
            session: "s1".into(),
            channel: "mic".into(),
            speaker: "You".into(),
            t_start_ms: 0,
            t_end_ms: 500,
            text: "partia".into(),
        })
        .unwrap();
        tx.send(WsEvent::Final {
            session: "s1".into(),
            channel: "mic".into(),
            speaker: "You".into(),
            t_start_ms: 0,
            t_end_ms: 900,
            text: "hello there".into(),
            latency_ms: 120,
        })
        .unwrap();

        // The feeder runs on the runtime; give it a beat.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let snap = ring.snapshot();
        assert_eq!(snap.len(), 1, "only the final lands in the ring");
        assert_eq!(snap[0].text, "hello there");
        assert_eq!(snap[0].speaker, "You");
    }
}
