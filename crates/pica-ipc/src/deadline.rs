//! A reader that bounds a whole frame, not each `read` call.

use std::io::{self, Read};
use std::net::TcpStream;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// A stream whose per-call read/write timeouts can be adjusted.
pub trait StreamTimeout {
    /// Sets the per-read socket timeout.
    ///
    /// # Errors
    ///
    /// Returns operating-system socket configuration errors.
    fn set_stream_read_timeout(&self, dur: Option<Duration>) -> io::Result<()>;

    /// Sets the per-write socket timeout.
    ///
    /// # Errors
    ///
    /// Returns operating-system socket configuration errors.
    fn set_stream_write_timeout(&self, dur: Option<Duration>) -> io::Result<()>;

    /// Performs a single read via a shared stream reference.
    ///
    /// # Errors
    ///
    /// Returns underlying I/O errors.
    fn read_stream(&self, buf: &mut [u8]) -> io::Result<usize>;
}

#[cfg(unix)]
impl StreamTimeout for UnixStream {
    fn set_stream_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(dur)
    }

    fn set_stream_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.set_write_timeout(dur)
    }

    fn read_stream(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}

impl StreamTimeout for TcpStream {
    fn set_stream_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(dur)
    }

    fn set_stream_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.set_write_timeout(dur)
    }

    fn read_stream(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}

/// Reads from a socket until a monotonic deadline. Each `read` gets only the
/// time that is left, so a peer that trickles one byte per timeout period
/// cannot keep a frame open indefinitely.
pub(crate) struct DeadlineReader<'a, S: StreamTimeout> {
    stream: &'a S,
    deadline: Instant,
}

impl<'a, S: StreamTimeout> DeadlineReader<'a, S> {
    /// A reader whose deadline is `budget` from now.
    pub(crate) fn new(stream: &'a S, budget: Duration) -> Self {
        Self {
            stream,
            deadline: Instant::now() + budget,
        }
    }
}

impl<S: StreamTimeout> Read for DeadlineReader<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "IPC frame deadline passed"))?;
        match self.stream.set_stream_read_timeout(Some(remaining)) {
            Ok(()) => {}
            // macOS refuses `setsockopt` once the peer has shut down; the read
            // below then returns the buffered bytes or EOF without blocking.
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
            Err(error) => return Err(error),
        }
        self.stream.read_stream(buf)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::{SocketAddr, TcpListener};

    use super::*;

    #[cfg(unix)]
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

    #[cfg(unix)]
    #[test]
    fn a_prompt_frame_is_read_whole() {
        let (reader, mut writer) = UnixStream::pair().expect("pair");
        writer.write_all(b"hello").expect("write");
        let mut input = DeadlineReader::new(&reader, Duration::from_secs(5));
        let mut buf = [0_u8; 5];
        input.read_exact(&mut buf).expect("read");
        assert_eq!(&buf, b"hello");
    }

    #[test]
    fn loopback_tcp_trickle_hits_the_total_deadline() {
        let listener =
            TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let feeder = std::thread::spawn(move || {
            let mut writer = TcpStream::connect(addr).expect("connect");
            for _ in 0..40 {
                if writer.write_all(b"x").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let (reader, _) = listener.accept().expect("accept");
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
}
