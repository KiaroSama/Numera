use numera_core as core;
use numera_core::{browser::adapter::Adapter, ownership::claims};
use serde_json::{Map, Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::Path,
    time::{Duration, Instant},
};

mod common;
#[allow(dead_code)]
#[path = "common/browser_fixture.rs"]
mod fixture;

fn wait_progress(path: &Path, phase: &str, bytes: usize) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(data) = fs::read(path)
            && let Ok(value) = serde_json::from_slice::<Value>(&data)
        {
            if value["phase"] == phase && value["bytes"].as_u64() == Some(bytes as u64) {
                return Ok(());
            }
            if value["phase"] == "failed" {
                return Err(io::Error::other(format!(
                    "Attach fixture refused request: kind={} os={}",
                    value["kind"], value["os"]
                )));
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Attach fixture progress was not observed",
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn response(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    match stream.take(8193).read_to_end(&mut bytes) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
        Err(error) => return Err(error),
    }
    if bytes.len() > 8192 {
        return Err(io::Error::other(
            "Attach fixture response exceeded its bound",
        ));
    }
    Ok(bytes)
}

fn run_request(
    progress: bool,
    request: impl FnOnce(&mut TcpStream, &Path) -> io::Result<Vec<u8>>,
) -> Result<(Vec<u8>, i32), Box<dyn std::error::Error>> {
    let temporary = common::TempDirectory::new("attach-fixture-regression")?;
    let root = temporary.path();
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let progress_path = root.join("attach-progress.json");
    let config = if progress {
        json!({"attach_progress": progress_path})
    } else {
        json!({})
    };
    let mut command = fixture::command(root, "attach", config)?;
    let mut adapter = Adapter::spawn(
        root,
        "fixture",
        "fixture-host",
        &mut command,
        Duration::from_secs(5),
    )?;
    adapter.open(
        "playwright",
        Map::from_iter([(
            "args".into(),
            json!([format!("--remote-debugging-port={port}")]),
        )]),
        Vec::new(),
        Duration::from_secs(5),
    )?;
    assert_eq!(
        claims::state(&claims::read(root, "fixture"), "fixture-host"),
        claims::State::Busy
    );
    let result = (|| {
        let mut stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        request(&mut stream, &progress_path)
    })();

    // Even a failed request must close and settle the original native owner.
    let close = adapter.call("close", Map::new(), Duration::from_secs(5));
    let exited = (|| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(code) = adapter.settled_exit()? {
                return Ok::<_, io::Error>(code);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Attach fixture did not exit after its close acknowledgement",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    })();
    adapter.finish(Duration::from_secs(5))?;
    assert!(matches!(
        claims::read(root, "fixture"),
        claims::Claim::Absent
    ));
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    assert_eq!(close?["closing"], true);
    let exit = exited?;
    let bytes = result?;
    drop(adapter);
    temporary.cleanup()?;
    Ok((bytes, exit))
}

#[test]
fn attach_fixture_rejects_eof_before_complete_headers() -> Result<(), Box<dyn std::error::Error>> {
    let (bytes, exit) = run_request(false, |stream, _| {
        stream
            .write_all(b"GET /json/version HTTP/1.1\r\nHost: localhost\r\nX-Fixture: incomplete")?;
        // EOF, not a scheduling delay, proves that no complete header can arrive.
        stream.shutdown(Shutdown::Write)?;
        response(stream)
    })?;
    assert!(
        bytes.is_empty(),
        "Attach fixture accepted an incomplete HTTP header ({} response bytes)",
        bytes.len()
    );
    assert_ne!(exit, 0, "Truncated request did not fail the real fixture");
    Ok(())
}

#[test]
fn attach_fixture_accepts_delayed_fragmented_headers_and_closes_cleanly()
-> Result<(), Box<dyn std::error::Error>> {
    let (bytes, exit) = run_request(true, |stream, progress| {
        // The accepted connection initially has no bytes. Each later fragment
        // follows observed consumption of its predecessor, not a blind sleep.
        wait_progress(progress, "accepted", 0)?;
        stream.write_all(b"GET /json/")?;
        wait_progress(progress, "read", b"GET /json/".len())?;
        stream.write_all(b"version HTTP/1.1\r\nHost: localhost\r\n")?;
        wait_progress(
            progress,
            "read",
            b"GET /json/version HTTP/1.1\r\nHost: localhost\r\n".len(),
        )?;
        stream.write_all(b"\r\n")?;
        response(stream)
    })?;
    assert_eq!(exit, 0, "Complete request did not close successfully");
    let text = String::from_utf8(bytes)?;
    let (header, body) = text
        .split_once("\r\n\r\n")
        .ok_or("HTTP response header absent")?;
    assert!(header.starts_with("HTTP/1.1 200 OK\r\n"));
    let value: Value = serde_json::from_str(body)?;
    assert_eq!(value["Browser"], "Fixture Chromium");
    assert!(value["webSocketDebuggerUrl"].as_str().is_some_and(|url| {
        url.starts_with("ws://127.0.0.1:") && url.ends_with("/devtools/browser/fixture")
    }));
    Ok(())
}
