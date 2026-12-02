use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Instant,
};

#[test]
fn executable_preserves_desktop_evidence_and_failed_checks()
-> Result<(), Box<dyn std::error::Error>> {
    let root = common::TempDirectory::new("update-cli-bridge")?;
    for (remote, expected, checked, exit) in [
        (
            r#"{"state":"available","app":{"current":"1.0.0","latest":"1.1.0","verified":true}}"#,
            "available",
            true,
            0,
        ),
        (
            r#"{"state":"current","app":{"current":"1.0.0","latest":null}}"#,
            "current",
            true,
            0,
        ),
        (
            r#"{"state":"incompatible","app":{"current":"1.0.0","latest":null}}"#,
            "incompatible",
            true,
            1,
        ),
        (
            r#"{"state":"error","message":"Release signature rejected"}"#,
            "failed_check",
            false,
            1,
        ),
        ("bad JSON", "failed_check", false, 1),
    ] {
        for args in [
            &["update", "check", "--channel", "app"][..],
            &["update", "check", "--channel", "app", "--json"],
        ] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            listener.set_nonblocking(true)?;
            let port = listener.local_addr()?.port();
            let bridge = thread::spawn(move || -> std::io::Result<()> {
                let end = Instant::now() + Duration::from_secs(8);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < end =>
                        {
                            thread::sleep(Duration::from_millis(15))
                        }
                        Err(error) => return Err(error),
                    }
                };
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(4)))?;
                stream.set_write_timeout(Some(Duration::from_secs(4)))?;
                let mut request = Vec::new();
                let mut chunk = [0; 1024];
                while !request.windows(4).any(|byte| byte == b"\r\n\r\n") && request.len() < 4096 {
                    let len = stream.read(&mut chunk)?;
                    if len == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..len]);
                }
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                assert!(text.starts_with("post /api/check "));
                assert!(text.contains("authorization: bearer synthetic-cli-update-token"));
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{remote}",
                    remote.len()
                )
            });
            let result = run_with_bridge(root.path(), args, Some(port));
            bridge
                .join()
                .map_err(|_| std::io::Error::other("Test bridge panicked"))??;
            let (code, output) = result?;
            let value: Value = serde_json::from_str(&output)?;
            assert_eq!(code, exit, "{value}");
            assert_eq!(value["state"], expected);
            assert_eq!(value["checked"], checked);
            if expected != "available" {
                assert!(value["app"]["latest"].is_null());
            }
        }
    }
    root.cleanup()?;
    Ok(())
}
