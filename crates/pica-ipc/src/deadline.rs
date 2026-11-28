//! A reader that bounds a whole frame, not each `read` call.

use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// Reads from a socket until a monotonic deadline. Each `read` gets only the
/// time that is left, so a peer that trickles one byte per timeout period
/// cannot keep a frame open indefinitely.
pub(crate) struct DeadlineReader<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl<'a> DeadlineReader<'a> {
    /// A reader whose deadline is `budget` from now.
    pub(crate) fn new(stream: &'a UnixStream, budget: Duration) -> Self {
        Self {
            stream,
            deadline: Instant::now() + budget,
        }
    }
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "IPC frame deadline passed"))?;
        match self.stream.set_read_timeout(Some(remaining)) {
            Ok(()) => {}
            // macOS refuses `setsockopt` once the peer has shut down; the read
            // below then returns the buffered bytes or EOF without blocking.
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
            Err(error) => return Err(error),
        }
        self.stream.read(buf)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn a_slow_trickle_hits_the_total_deadline() {
        let (reader, writer) = UnixStream::pair().expect("pair");
        let feeder = std::thread::spawn(move || {
            let mut writer = writer;
            for _ in 0..40 {
                if writer.write_all(b"x").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let mut input = DeadlineReader::new(&reader, Duration::from_millis(150));
        let started = Instant::now();
        let mut sink = Vec::new();
        let error = input.read_to_end(&mut sink).expect_err("deadline");
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ),
            "{error:?}"
        );
        assert!(started.elapsed() < Duration::from_millis(600));
        assert!(!sink.is_empty(), "bytes before the deadline were read");
        drop(reader);
        feeder.join().expect("feeder");
    }

    #[test]
    fn a_prompt_frame_is_read_whole() {
        let (reader, mut writer) = UnixStream::pair().expect("pair");
        writer.write_all(b"hello").expect("write");
        let mut input = DeadlineReader::new(&reader, Duration::from_secs(5));
        let mut buf = [0_u8; 5];
        input.read_exact(&mut buf).expect("read");
        assert_eq!(&buf, b"hello");
    }
}
