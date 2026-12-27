//! The bounded queue between an adapter's receive threads and the session that polls it.
//!
//! An unbounded queue lets a flood of traffic eat memory without limit whenever the consumer
//! stalls. This one holds [`CAPACITY`] events and then either pushes back on the sender
//! ([`EventSender::send_waiting`], for TCP, where the peer's window slows down) or drops and
//! counts ([`EventSender::send_lossy`], for UDP, where the sender cannot be slowed down).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::Duration;

use crate::{Event, Status};

/// Events waiting for the session.
pub const CAPACITY: usize = 32_768;

#[derive(Clone)]
pub struct EventSender {
    tx: SyncSender<Event>,
    dropped: Arc<AtomicU64>,
    /// Drops not yet reported with a warning.
    unreported: Arc<AtomicU64>,
}

pub fn channel() -> (EventSender, Receiver<Event>) {
    channel_with(CAPACITY)
}

pub fn channel_with(capacity: usize) -> (EventSender, Receiver<Event>) {
    let (tx, rx) = mpsc::sync_channel(capacity);
    let sender = EventSender {
        tx,
        dropped: Arc::default(),
        unreported: Arc::default(),
    };
    (sender, rx)
}

impl EventSender {
    /// Events dropped so far because the session did not keep up.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Waits for room, so the producer slows down. Gives up when `stop` is set or the session
    /// is gone. Returns whether the event was queued.
    pub fn send_waiting(&self, mut event: Event, stop: &AtomicBool) -> bool {
        loop {
            match self.tx.try_send(event) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(back)) => {
                    if stop.load(Ordering::Relaxed) {
                        return false;
                    }
                    event = back;
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    /// Drops the event when the queue is full and says so with a warning as soon as there is
    /// room again. Returns whether the event was queued.
    pub fn send_lossy(&self, event: Event) -> bool {
        let pending = self.unreported.swap(0, Ordering::Relaxed);
        if pending > 0 {
            let warning = Event::Status(Status::Warning(format!(
                "{pending} received messages were dropped because the session fell behind"
            )));
            if self.tx.try_send(warning).is_err() {
                self.unreported.fetch_add(pending, Ordering::Relaxed);
            }
        }
        match self.tx.try_send(event) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                self.unreported.fetch_add(1, Ordering::Relaxed);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Makes a waiting `poll` return at once. Nothing happens when the queue is full, because
    /// a full queue wakes the session anyway.
    pub fn wake(&self) {
        let _ = self.tx.try_send(Event::Wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Payload;

    fn message() -> Event {
        Event::Message(crate::Message {
            endpoint: "e".into(),
            payload: Payload::Bytes(vec![]),
            peer: None,
            received_at: std::time::SystemTime::now(),
            source_time: None,
            sample: None,
        })
    }

    #[test]
    fn a_full_lossy_queue_counts_drops_and_reports_them_later() {
        let (tx, rx) = channel_with(2);
        assert!(tx.send_lossy(message()));
        assert!(tx.send_lossy(message()));
        assert!(!tx.send_lossy(message()));
        assert!(!tx.send_lossy(message()));
        assert_eq!(tx.dropped(), 2);
        rx.recv().unwrap();
        rx.recv().unwrap();
        assert!(tx.send_lossy(message()));
        let warning = rx.recv().unwrap();
        assert!(matches!(&warning, Event::Status(Status::Warning(w)) if w.starts_with("2 ")));
        assert!(matches!(rx.recv().unwrap(), Event::Message(_)));
    }

    #[test]
    fn waiting_gives_up_on_stop() {
        let (tx, _rx) = channel_with(1);
        let stop = AtomicBool::new(false);
        assert!(tx.send_waiting(message(), &stop));
        stop.store(true, Ordering::Relaxed);
        assert!(!tx.send_waiting(message(), &stop));
    }

    #[test]
    fn wake_never_blocks() {
        let (tx, rx) = channel_with(1);
        tx.wake();
        tx.wake();
        assert!(matches!(rx.recv().unwrap(), Event::Wake));
    }
}
