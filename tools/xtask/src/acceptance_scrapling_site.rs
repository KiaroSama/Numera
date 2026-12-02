//! A bounded loopback-only page fixture; it never forwards browser requests.
use crate::ci::{Result, fail};
use std::{
    io::{self, BufRead, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) struct Site {
    port: u16,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

fn serve(stream: TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut request = String::new();
    let mut reader = io::BufReader::new(super::super::DeadlineReader {
        stream,
        end: Instant::now() + Duration::from_secs(2),
    });
    {
        let mut remaining = 8192usize;
        loop {
            let mut line = String::new();
            let count = reader
                .by_ref()
                .take((remaining + 1) as u64)
                .read_line(&mut line)?;
            if count == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Loopback fixture peer closed before its request",
                ));
            }
            if count > remaining {
                return Err(io::Error::other(
                    "Loopback fixture request exceeded its bound",
                ));
            }
            remaining -= count;
            if request.is_empty() {
                request = line.clone();
            }
            if line == "\r\n" {
                break;
            }
        }
    }
    let mut stream = reader.into_inner().stream;
    let (title, marker) = if request.starts_with("GET /a ") {
        ("Native parser A", "native-parser-marker-a")
    } else if request.starts_with("GET /b ") {
        ("Native parser B", "native-parser-marker-b")
    } else if request.starts_with("GET /c ") {
        ("Native parser QA", "native-parser-marker-c")
    } else {
        ("Native parser fixture", "unused-native-parser-marker")
    };
    let body = format!(
        "<!doctype html><html><head><title>{title}</title></head><body><p class=\"selected\">{marker}</p><a id=\"leave-origin\" href=\"about:blank\">Leave the fixture origin</a></body></html>"
    );
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

impl Site {
    pub(super) fn new() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(300);
            while !stopping.load(Ordering::Acquire) {
                if Instant::now() >= deadline {
                    return Err(io::Error::other(
                        "Loopback fixture lifetime exceeded its budget",
                    ));
                }
                match listener.accept() {
                    Ok((stream, _)) => match serve(stream) {
                        Ok(()) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::UnexpectedEof
                                    | io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::BrokenPipe
                                    | io::ErrorKind::TimedOut
                                    | io::ErrorKind::WouldBlock
                            ) => {}
                        Err(error) => return Err(error),
                    },
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        });
        Ok(Self {
            port,
            stop,
            worker: Some(worker),
        })
    }

    pub(super) fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    pub(super) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin())
    }

    pub(super) fn finish(mut self) -> Result<()> {
        self.stop.store(true, Ordering::Release);
        match self
            .worker
            .take()
            .ok_or("Loopback fixture worker missing")?
            .join()
        {
            Ok(result) => result.map_err(Into::into),
            Err(_) => fail("Loopback fixture worker panicked"),
        }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
