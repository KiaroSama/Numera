use numera_core as core;
use numera_core::{browser::adapter::Adapter, ownership::claims};
use serde_json::{Map, Value, json};
use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

mod common;
#[allow(dead_code)]
#[path = "common/browser_fixture.rs"]
mod fixture;

const WAIT: Duration = Duration::from_secs(3);
const SHORT: Duration = Duration::from_millis(100);

fn spawn(root: &Path, mut config: Value) -> io::Result<Adapter> {
    config["root"] = json!(root);
    #[cfg(target_os = "linux")]
    let hold_reads = config["hold_reads"] == true;
    let mut child = fixture::command(root, "reply-correlation", config)?;
    #[cfg(target_os = "linux")]
    if hold_reads {
        use std::os::unix::process::CommandExt;
        // Linux ARM64 hosts with 64 KiB pages may default to a 1 MiB pipe.
        // SAFETY: after stdin redirection the child only invokes async-signal-safe
        // fcntl with integer arguments and captures errno on failure.
        #[allow(unsafe_code)]
        unsafe {
            child.pre_exec(|| {
                if libc::fcntl(libc::STDIN_FILENO, libc::F_SETPIPE_SZ, 4096) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    Adapter::spawn(root, "a", "fixture-host", &mut child, WAIT)
}

fn marker(text: &str) -> Map<String, Value> {
    Map::from_iter([("marker".to_owned(), json!(text))])
}

fn close(adapter: &mut Adapter, root: &Path) -> io::Result<()> {
    assert_eq!(
        adapter.call("close", marker("final"), WAIT)?,
        json!({"operation":"close","marker":"final"})
    );
    let end = Instant::now() + WAIT;
    loop {
        if let Some(code) = adapter.settled_exit()? {
            assert_eq!(code, 0);
            break;
        }
        assert!(Instant::now() < end, "Fixture did not exit");
        std::thread::sleep(Duration::from_millis(5));
    }
    adapter.finish(WAIT)?;
    assert!(matches!(claims::read(root, "a"), claims::Claim::Absent));
    Ok(())
}

fn seen(root: &Path) -> io::Result<Value> {
    Ok(serde_json::from_slice(&fs::read(root.join("seen.json"))?)?)
}

#[test]
fn a_late_snapshot_is_consumed_once_and_each_following_call_receives_its_own_reply()
-> io::Result<()> {
    for late_reply in ["success", "operation-error"] {
        let temporary = common::TempDirectory::new("browser-rpc-late")?;
        let root = temporary.path();
        let mut adapter = spawn(root, json!({"late_reply": late_reply}))?;
        let late = adapter
            .call("html-snapshot", marker("expired"), SHORT)
            .expect_err("The held snapshot must expire");
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        fs::write(root.join("release"), b"ready")?;
        for token in ["first", "second"] {
            assert_eq!(
                adapter.call("list-pages", marker(token), WAIT)?,
                json!({"operation":"list-pages","marker":token})
            );
        }
        close(&mut adapter, root)?;
        assert_eq!(
            seen(root)?,
            json!([
                "hello",
                "html-snapshot",
                "list-pages",
                "list-pages",
                "close"
            ])
        );
    }
    Ok(())
}

#[test]
fn a_caller_can_expire_while_draining_without_issuing_or_replaying_work() -> io::Result<()> {
    let temporary = common::TempDirectory::new("browser-rpc-drain")?;
    let root = temporary.path();
    let mut adapter = spawn(root, json!({}))?;
    for operation in ["html-snapshot", "page-action", "page-action"] {
        let error = adapter
            .call(operation, Map::new(), SHORT)
            .expect_err("A held snapshot or its pending drain must expire");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
    assert!(matches!(claims::read(root, "a"), claims::Claim::Record(_)));
    fs::write(root.join("release"), b"ready")?;
    assert_eq!(
        adapter.call("list-pages", marker("accepted"), WAIT)?["marker"],
        "accepted"
    );
    close(&mut adapter, root)?;
    assert_eq!(
        seen(root)?,
        json!(["hello", "html-snapshot", "list-pages", "close"])
    );
    Ok(())
}

#[test]
fn draining_the_old_reply_and_waiting_for_the_current_one_share_a_deadline() -> io::Result<()> {
    let temporary = common::TempDirectory::new("browser-rpc-one-budget")?;
    let root = temporary.path();
    let mut adapter = spawn(root, json!({"hold_list": true}))?;
    assert_eq!(
        adapter
            .call("html-snapshot", Map::new(), SHORT)
            .expect_err("The held snapshot must expire")
            .kind(),
        io::ErrorKind::TimedOut
    );
    let (elapsed, error) = std::thread::scope(|scope| -> io::Result<_> {
        let started = Instant::now();
        let release = scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(600));
            fs::write(root.join("release"), b"ready")
        });
        let error = adapter
            .call(
                "list-pages",
                marker("also-expired"),
                Duration::from_millis(1000),
            )
            .expect_err("The current reply must expire within the original deadline");
        let elapsed = started.elapsed();
        release.join().expect("The release thread must not panic")?;
        Ok((elapsed, error))
    })?;
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(
        elapsed < Duration::from_millis(1400),
        "Reply wait reset the original budget: {elapsed:?}"
    );
    fs::write(root.join("release-list"), b"ready")?;
    close(&mut adapter, root)?;
    assert_eq!(
        seen(root)?,
        json!(["hello", "html-snapshot", "list-pages", "close"])
    );
    Ok(())
}

#[test]
fn accepted_write_whose_confirmation_times_out_is_drained_after_the_peer_reads() -> io::Result<()> {
    let temporary = common::TempDirectory::new("browser-rpc-write")?;
    let root = temporary.path();
    let mut adapter = spawn(root, json!({"hold_reads": true}))?;
    // The peer acknowledged hello, then stopped reading. A frame larger than the
    // pipe buffer cannot finish writing until the release marker appears.
    let fields = Map::from_iter([("padding".to_owned(), json!("x".repeat(950_000)))]);
    let error = adapter
        .call("html-snapshot", fields, SHORT)
        .expect_err("The blocked request writer must expire");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(error.to_string().contains("request write"), "{error}");
    fs::write(root.join("release"), b"ready")?;
    assert_eq!(
        adapter.call("list-pages", marker("current"), WAIT)?["marker"],
        "current"
    );
    close(&mut adapter, root)?;
    assert_eq!(
        seen(root)?,
        json!(["hello", "html-snapshot", "list-pages", "close"])
    );
    Ok(())
}

#[test]
fn malformed_duplicate_future_and_unsubmitted_replies_are_refused() -> io::Result<()> {
    for bad in [
        "missing-result",
        "missing-error",
        "duplicate",
        "future",
        "old",
    ] {
        let temporary = common::TempDirectory::new("browser-rpc-invalid")?;
        let root = temporary.path();
        let mut adapter = spawn(root, json!({"late_reply":bad}))?;
        // Reserve an ID that never enters the writer queue. The "old" case
        // substitutes this exact ID for the outstanding snapshot's reply.
        let fields = Map::from_iter([("padding".to_owned(), json!("x".repeat(1_048_576)))]);
        assert_eq!(
            adapter
                .call("oversized", fields, WAIT)
                .expect_err("An oversized request must be rejected before submission")
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            adapter
                .call("html-snapshot", Map::new(), SHORT)
                .expect_err("The held snapshot must expire")
                .kind(),
            io::ErrorKind::TimedOut
        );
        fs::write(root.join("release"), b"ready")?;
        let error = adapter
            .call("list-pages", marker("current"), WAIT)
            .expect_err("An invalid response envelope must be rejected");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{bad}");
        adapter.finish(WAIT)?;
        assert!(matches!(claims::read(root, "a"), claims::Claim::Absent));
    }
    Ok(())
}
