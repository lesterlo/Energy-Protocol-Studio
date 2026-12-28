use super::{Error, Instant, Packet, QUEUE_SIZE};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError, TrySendError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct Capture {
    stop: Sender<()>,
    reader: Option<JoinHandle<()>>,
    packets: Receiver<Packet>,
    dropped: Arc<AtomicU64>,
}

impl Capture {
    pub(super) fn spawn(
        mut read: impl FnMut() -> Result<Option<Vec<u8>>, Error> + Send + 'static,
    ) -> Result<Self, Error> {
        let (sender, packets) = mpsc::sync_channel(QUEUE_SIZE);
        let (stop, shutdown) = mpsc::channel();
        let dropped = Arc::new(AtomicU64::default());
        let overflows = dropped.clone();
        let reader = thread::Builder::new()
            .name("goose-pcap".into())
            .spawn(move || {
                while let Err(TryRecvError::Empty) = shutdown.try_recv() {
                    match read() {
                        Ok(Some(bytes)) => match sender.try_send((Instant::now(), bytes)) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => {
                                overflows.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(TrySendError::Disconnected(_)) => break,
                        },
                        Ok(None) => {
                            if !matches!(
                                shutdown.recv_timeout(Duration::from_millis(5)),
                                Err(RecvTimeoutError::Timeout)
                            ) {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| Error(e.to_string()))?;
        Ok(Self {
            stop,
            reader: Some(reader),
            packets,
            dropped,
        })
    }

    pub fn try_frame(&self) -> Result<Option<Packet>, Error> {
        match self.packets.try_recv() {
            Ok(frame) => Ok(Some(frame)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Error(
                "Packet capture stopped. Check the network interface.".into(),
            )),
        }
    }

    /// Local queue overflows only. Does not include upstream packet loss.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        if let Some(reader) = self.reader.take() {
            let _ = self.stop.send(());
            let _ = reader.join();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_reader_can_stop_twice() {
        let (tx, rx) = mpsc::channel();
        let mut capture = Capture::spawn(move || {
            tx.send(()).unwrap();
            Ok(None)
        })
        .unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(capture.try_frame().unwrap().is_none());
        capture.stop();
        capture.stop();
        assert!(capture.try_frame().is_err());
    }

    #[test]
    fn bounded_queue_preserves_empty_marker_and_counts_overflows() {
        let (tx, rx) = mpsc::channel();
        let mut count = 0;
        let start = Instant::now();
        let mut capture = Capture::spawn(move || {
            count += 1;
            match count {
                1 => Ok(Some(Vec::new())),
                n if n <= QUEUE_SIZE + 1 => Ok(Some(vec![2])),
                _ => {
                    tx.send(()).unwrap();
                    Err(Error("capture stopped".into()))
                }
            }
        })
        .unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        capture.stop();
        assert_eq!(capture.dropped(), 1);
        let (received, frame) = capture.try_frame().unwrap().unwrap();
        assert!((start..=Instant::now()).contains(&received));
        assert!(frame.is_empty());
        for _ in 1..QUEUE_SIZE {
            assert_eq!(capture.try_frame().unwrap().unwrap().1, [2]);
        }
        assert!(capture.try_frame().is_err());
    }
}
