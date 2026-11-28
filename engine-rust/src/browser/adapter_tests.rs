use super::*;
use crate as core;
#[allow(dead_code)]
mod fixture {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/common/browser_fixture.rs"
    ));
}
#[test]
fn polling_error_still_settles_sdk_tree_and_owned_relay() -> io::Result<()> {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-temp")
        .join(format!("adapter-cleanup-{:x}", u64::from_le_bytes(nonce)));
    std::fs::create_dir_all(
        root.parent()
            .ok_or_else(|| io::Error::other("Fixture parent missing"))?,
    )?;
    std::fs::create_dir(&root)?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut command = fixture::command(&root, "rpc", json!({}))?;
        let mut adapter = Adapter::spawn(
            &root,
            "a",
            "fixture-host",
            &mut command,
            Duration::from_secs(5),
        )?;
        let proxy = crate::proxy::Proxy::from_record(&json!({"server":"http://127.0.0.1:9","username":"fixture","password":null,"country":null}),false).map_err(io::Error::other)?;
        let relay = crate::network::relay::Relay::start(&proxy)?;
        let address = reqwest::Url::parse(&relay.url()?).map_err(io::Error::other)?;
        let address = std::net::SocketAddr::new(
            "127.0.0.1".parse().map_err(io::Error::other)?,
            address
                .port()
                .ok_or_else(|| io::Error::other("Relay port missing"))?,
        );
        adapter.own_relay(relay)?;
        let called = std::cell::Cell::new(false);
        adapter.finish_observed(Duration::from_secs(5), |_| {
            called.set(true);
            Err(io::Error::other("Fixture process observation failure"))
        })?;
        assert!(called.get(), "Polling error path not exercised");
        assert!(adapter.relay.is_none());
        assert!(adapter.reader.is_none() && adapter.writer.is_none());
        assert!(
            std::net::TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err(),
            "Polling failure skipped relay closure"
        );
        assert!(matches!(
            crate::ownership::claims::read(&root, "a"),
            crate::ownership::claims::Claim::Absent
        ));
        Ok(())
    }));
    let cleanup = std::fs::remove_dir_all(&root);
    let result = match result {
        Ok(result) => result,
        Err(panic) => {
            if let Err(error) = cleanup {
                eprintln!("Cleanup regression fixture removal failed: {error}");
            }
            std::panic::resume_unwind(panic)
        }
    };
    cleanup?;
    result
}
