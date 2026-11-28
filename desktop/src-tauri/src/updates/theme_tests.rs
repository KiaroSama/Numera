use super::*;
use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::Mutex,
    time::Duration,
};

fn post(
    endpoint: &str,
    origin: &str,
    token: Option<&str>,
    body: &str,
) -> io::Result<(u16, serde_json::Value)> {
    let mut stream = TcpStream::connect(endpoint.trim_start_matches("http://"))?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let auth = token.map_or_else(String::new, |token| {
        format!("X-Numera-Update-Token: {token}\r\n")
    });
    write!(stream, "POST /theme HTTP/1.1\r\nOrigin: {origin}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw)?;
    let (header, body) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| io::Error::other("No HTTP response"))?;
    let code = header
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .parse()
        .map_err(io::Error::other)?;
    Ok((code, serde_json::from_str(body).map_err(io::Error::other)?))
}

#[test]
fn theme_requires_the_pinned_origin_and_exact_token() -> io::Result<()> {
    let fixture = Scratch::new();
    let service = Service::new(fixture.0.clone(), 1, "fixture".into(), Arc::new(|| {}))?;
    let received = Arc::new(Mutex::new(Vec::<String>::new()));
    let record = Arc::clone(&received);
    let bridge = bridge::Bridge::start_with_theme(
        service,
        1,
        bridge::Bridge::listen()?,
        Some(Arc::new(move |theme| {
            record
                .lock()
                .expect("callback state")
                .push(theme.to_owned())
        })),
    )?;
    let injection = bridge.injection();
    let (_, config) = injection.split_once("{value:").expect("bridge injection");
    let config: serde_json::Value = serde_json::from_str(
        config
            .split_once(",configurable:")
            .expect("bridge config")
            .0,
    )?;
    let endpoint = config["endpoint"].as_str().expect("bridge endpoint");
    let token = config["token"].as_str().expect("bridge token");
    for (origin, auth) in [
        (bridge.origin(), None),
        (bridge.origin(), Some("wrong")),
        ("http://127.0.0.1:2", Some(token)),
    ] {
        assert_eq!(post(endpoint, origin, auth, "")?.0, 403);
    }
    for invalid in [r#"{"theme":"system"}"#, r#"{"theme":true}"#, "{", "{}"] {
        assert_eq!(
            post(endpoint, bridge.origin(), Some(token), invalid)?.0,
            400
        );
    }
    assert!(received.lock().expect("callback state").is_empty());
    for theme in ["light", "dark"] {
        assert_eq!(
            post(
                endpoint,
                bridge.origin(),
                Some(token),
                &json!({"theme":theme}).to_string()
            )?,
            (200, json!({"ok":true,"theme":theme}))
        );
    }
    assert_eq!(*received.lock().expect("callback state"), ["light", "dark"]);
    Ok(())
}
