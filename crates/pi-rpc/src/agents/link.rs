//! The way to the agent's stdin. A thread writes in it, so that an agent that
//! doesn't read holds nobody: the user can still stop it and leave.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

use serde_json::Value;

use super::host::Input;

/// How many bytes can wait behind the line being written. A message takes the
/// images of the user, of 20 MB at most.
const MOST: usize = 64 << 20;

/// None before the agent starts.
pub(super) struct Link(Option<Open>);

struct Open {
    lines: Sender<String>,
    waiting: Arc<AtomicUsize>,
    writer: JoinHandle<()>,
    /// Which start of the agent it is, and who hears that it can't go on.
    start: u32,
    input: Sender<Input>,
}

impl Link {
    pub fn none() -> Self {
        Self(None)
    }

    /// To the agent's `start`th process, until this is dropped and all it was
    /// given is written.
    pub fn new(
        mut stdin: impl Write + Send + 'static,
        start: u32,
        input: Sender<Input>,
    ) -> std::io::Result<Self> {
        let (lines, given) = channel::<String>();
        let waiting = Arc::new(AtomicUsize::new(0));
        let left = waiting.clone();
        let thread = std::thread::Builder::new().name("agent-stdin".into());
        let writer = thread.spawn(move || {
            for line in given {
                left.fetch_sub(line.len(), Ordering::Relaxed);
                let written = stdin.write_all(line.as_bytes());
                if written.and_then(|()| stdin.flush()).is_err() {
                    // The program is gone, and the end of its output says so.
                    break;
                }
            }
        })?;
        Ok(Self(Some(Open {
            lines,
            waiting,
            writer,
            start,
            input,
        })))
    }

    /// Writes one line, after those before it. When too much waits already,
    /// the agent ends: it never misses one unsaid.
    pub fn send(&mut self, record: &Value) {
        let Some(open) = &self.0 else { return };
        let line = format!("{record}\n");
        let before = open.waiting.fetch_add(line.len(), Ordering::Relaxed);
        if before > 0 && before + line.len() > MOST {
            let stderr = "it stopped reading, and too much waits for it".into();
            let start = open.start;
            let _ = open.input.send(Input::Ended { start, stderr });
            self.0 = None;
            return;
        }
        let _ = open.lines.send(line);
    }

    /// Nothing more comes: what waits is still written, and then the agent's
    /// input ends. Gives the thread that does it.
    pub fn close(self) -> Option<JoinHandle<()>> {
        self.0.map(|open| open.writer)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    /// A stdin that takes a write each time it is told to.
    struct Slow {
        turns: Receiver<()>,
        taken: Sender<Vec<u8>>,
    }

    impl Write for Slow {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.turns.recv().map_err(std::io::Error::other)?;
            self.taken.send(bytes.into()).unwrap();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn what_waits_is_written_in_order_before_the_input_ends() {
        let ((turn, turns), (taken, took)) = (channel(), channel());
        let mut link = Link::new(Slow { turns, taken }, 1, channel().0).unwrap();
        (0..50).for_each(|n| link.send(&json!(n)));
        let writer = link.close().unwrap();
        for n in 0..50 {
            assert!(!writer.is_finished());
            turn.send(()).unwrap();
            assert_eq!(took.recv().unwrap(), format!("{n}\n").as_bytes());
        }
        // Dropped, as a pipe is closed.
        assert!(took.recv().is_err());
        writer.join().unwrap();
    }

    #[test]
    fn one_goes_whatever_its_size_and_too_many_end_the_agent() {
        let ((turn, turns), (taken, took)) = (channel(), channel());
        let (input, ended) = channel();
        let mut link = Link::new(Slow { turns, taken }, 7, input).unwrap();
        let big = json!("x".repeat(MOST));
        link.send(&big);
        turn.send(()).unwrap();
        assert!(took.recv().unwrap().len() > MOST);
        let quiet = ended.recv_timeout(Duration::from_millis(50));
        assert!(matches!(quiet, Err(RecvTimeoutError::Timeout)));
        // The writer has one of these at most: the rest wait.
        let half = json!("x".repeat(MOST / 2));
        (0..4).for_each(|_| link.send(&half));
        let Ok(Input::Ended { start: 7, stderr }) = ended.recv() else {
            panic!("it goes on");
        };
        assert!(stderr.contains("stopped reading"), "{stderr}");
        // Said once.
        assert!(ended.recv().is_err());
    }
}
