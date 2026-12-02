#![cfg(all(
    feature = "test-support",
    feature = "native-product",
    feature = "native-browser"
))]

use numera_core::{
    browser::runtime::Runtime,
    http::server::{Options, Server},
    ownership::capture::{self, Limits},
    storage::repo::ProfileRepo,
};
use serde_json::{Value, json};
use std::{path::Path, process::Command, time::Duration};

use numera_core as core;
mod common;
#[allow(dead_code)]
#[path = "common/browser_fixture.rs"]
mod fixture;

const TOKEN: &str = "synthetic-fleet-outcomes-token";
const BUDGET: Duration = Duration::from_secs(15);
type TestResult = Result<(), Box<dyn std::error::Error>>;

fn cli(
    root: &Path,
    endpoint: &str,
    args: &[&str],
    json_output: bool,
) -> Result<capture::Output, capture::Failure> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_numera-engine"));
    command
        .arg("--data-dir")
        .arg(root)
        .args(args)
        .env("NUMERA_API_URL", endpoint)
        .env("NUMERA_API_TOKEN", TOKEN)
        .env("NUMERA_LOG_DIR", root.join("logs"))
        .env_remove("NUMERA_PASSWORD")
        .env_remove("NUMERA_NATIVE_JOB_GATE");
    if json_output {
        command.arg("--json");
    }
    capture::run(
        &mut command,
        Limits {
            wall: BUDGET,
            idle: BUDGET,
            bytes: 128 * 1024,
            cleanup: Duration::from_secs(3),
        },
    )
}

struct Client(tokio::runtime::Runtime, reqwest::Client);

impl Client {
    fn new() -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let client = reqwest::Client::builder()
            .timeout(BUDGET)
            .no_proxy()
            .build()
            .map_err(std::io::Error::other)?;
        Ok(Self(runtime, client))
    }

    fn post(
        &self,
        endpoint: &str,
        path: &str,
        body: &Value,
    ) -> Result<(u16, Value), Box<dyn std::error::Error>> {
        self.0.block_on(async {
            let response = self
                .1
                .post(format!("{endpoint}{path}"))
                .bearer_auth(TOKEN)
                .header("content-type", "application/json")
                .body(serde_json::to_vec(body)?)
                .send()
                .await?;
            let status = response.status().as_u16();
            Ok((status, serde_json::from_slice(&response.bytes().await?)?))
        })
    }
}

#[test]
fn fleet_reports_success_partial_failure_and_bad_counts_across_surfaces() -> TestResult {
    let temporary = common::TempDirectory::new("fleet-outcomes")?;
    let root = temporary.path();
    let seen = root.join("fleet-requests.json");
    let confirmed_seen = root.join("fleet-confirmed-requests.json");
    let adapter = fixture::executable(
        &root.join("fleet-sdk"),
        "fleet",
        json!({"seen":seen,"confirmed_profile":"confirmed","confirmed_seen":confirmed_seen}),
    )?;
    let mut server = Server::start(Options {
        root: root.into(),
        address: "127.0.0.1:0".parse()?,
        token: TOKEN.into(),
        origins: String::new(),
        insecure_override: String::new(),
        password: None,
        host: "fixture".into(),
        installed: Default::default(),
        dashboard: None,
        browser: Runtime {
            adapter,
            cwd: root.into(),
            home: root.into(),
            logs: root.join("logs"),
            country: None,
            relay: None,
            binary_options: Default::default(),
            deployment: None,
            registry: None,
        },
    })?;
    server.wait_ready(BUDGET)?;
    let endpoint = format!("http://{}", server.address());
    let repo = ProfileRepo::new(root.into(), None);
    let now = numera_core::native_entry::now()?;
    let profile = numera_core::conversion::to_engine(
        &json!({"id":"owned","name":"Owned","seed":42,"engine":"playwright"}),
        now,
    )?;
    repo.save(profile, now)?;
    let client = Client::new()?;
    for (ids, outcome, exit, succeeded, failed) in [
        (&["owned"][..], "succeeded", 0, 1, 0),
        (&["owned", "missing"][..], "partial", 3, 1, 1),
        (&["missing"][..], "failed", 1, 0, 1),
    ] {
        let arguments = json!({"action":"stop","profile_ids":ids});
        let (status, batch) = client.post(&endpoint, "/api/fleet/sync", &arguments)?;
        assert_eq!(status, 200, "{batch}");
        assert_eq!(batch["outcome"], outcome);
        assert_eq!(batch["exit_code"], exit);
        assert_eq!(
            batch["summary"],
            json!({"total":ids.len(),"succeeded":succeeded,"failed":failed,"unknown":0})
        );
        let mut args = vec!["fleet", "stop"];
        for &id in ids {
            args.extend(["--profile", id]);
        }
        for json_output in [false, true] {
            let actual = cli(root, &endpoint, &args, json_output)?;
            assert_eq!(actual.exit, exit);
            assert_eq!(serde_json::from_slice::<Value>(&actual.stdout)?, batch);
        }
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fleet_sync","arguments":arguments}});
        let (status, response) = client.post(&endpoint, "/api/mcp", &request)?;
        assert_eq!(status, 200);
        assert_tool(&response["result"], &batch, exit);
        assert_stdio(root, &endpoint, &request, &batch, exit)?;
    }
    for ids in [&[][..], &["a", "b", "c", "d", "e"][..]] {
        let arguments = json!({"action":"stop","profile_ids":ids});
        assert_eq!(
            client.post(&endpoint, "/api/fleet/sync", &arguments)?.0,
            400
        );
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fleet_sync","arguments":arguments}});
        let response = client.post(&endpoint, "/api/mcp", &request)?.1;
        assert_eq!(response["result"]["isError"], true);
        let stdio = stdio_result(root, &endpoint, &request)?;
        assert_eq!(stdio["isError"], true);
        assert!(stdio["structuredContent"]["results"].is_null());
        let mut args = vec!["fleet", "stop"];
        for &id in ids {
            args.extend(["--profile", id]);
        }
        assert_ne!(cli(root, &endpoint, &args, true)?.exit, 0);
    }
    assert_eq!(
        client
            .post(
                &endpoint,
                "/api/fleet/start",
                &json!({"profile_ids":["owned"]})
            )?
            .1["exit_code"],
        0
    );
    let args =
        json!({"action":"navigate","profile_ids":["owned"],"url":"http://127.0.0.1:9/fixture"});
    let (status, unknown) = client.post(&endpoint, "/api/fleet/sync", &args)?;
    assert_eq!(status, 200);
    assert_eq!(unknown["exit_code"], 4);
    assert_eq!(unknown["outcome"], "outcome_unknown");
    assert_eq!(
        unknown["summary"],
        json!({"total":1,"succeeded":0,"failed":0,"unknown":1})
    );
    assert_eq!(
        unknown["results"],
        json!([{"profile_id":"owned","ok":false,"error":"Fixture did not confirm navigation"}])
    );
    let output = cli(
        root,
        &endpoint,
        &[
            "fleet",
            "sync",
            "--action",
            "navigate",
            "--profile",
            "owned",
            "--url",
            "http://127.0.0.1:9/fixture",
        ],
        true,
    )?;
    assert_eq!(output.exit, 4);
    assert_eq!(serde_json::from_slice::<Value>(&output.stdout)?, unknown);
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fleet_sync","arguments":args}});
    let (_, response) = client.post(&endpoint, "/api/mcp", &request)?;
    assert_tool(&response["result"], &unknown, 4);
    assert_stdio(root, &endpoint, &request, &unknown, 4)?;
    let operations: Vec<Value> = serde_json::from_slice(&std::fs::read(&seen)?)?;
    assert_eq!(
        operations
            .iter()
            .filter(|entry| entry["operation"] == "page-action")
            .count(),
        4,
        "Each transport must submit the uncertain operation exactly once"
    );
    let confirmed = numera_core::conversion::to_engine(
        &json!({"id":"confirmed","name":"Confirmed","seed":43,"engine":"playwright"}),
        now,
    )?;
    repo.save(confirmed, now)?;
    assert_eq!(
        client
            .post(
                &endpoint,
                "/api/fleet/start",
                &json!({"profile_ids":["confirmed"]})
            )?
            .1["exit_code"],
        0
    );
    let traces = [seen.as_path(), confirmed_seen.as_path()];
    assert_eq!(navigation_counts(traces)?, [4, 0]);
    for ids in [["owned", "confirmed"], ["confirmed", "owned"]] {
        let arguments =
            json!({"action":"navigate","profile_ids":ids,"url":"http://127.0.0.1:9/fixture"});
        let before = navigation_counts(traces)?;
        let (status, mixed) = client.post(&endpoint, "/api/fleet/sync", &arguments)?;
        assert_navigation_delta(traces, before, "HTTP", &ids)?;
        assert_eq!(status, 200);
        assert_eq!(
            mixed["outcome"], "outcome_unknown",
            "A confirmed sibling must not hide an uncertain external action: {mixed}"
        );
        assert_eq!(mixed["exit_code"], 4);
        assert_eq!(
            mixed["summary"],
            json!({"total":2,"succeeded":1,"failed":0,"unknown":1})
        );
        assert_eq!(
            mixed["results"],
            json!(ids.map(|id| {
                if id == "owned" {
                    json!({"profile_id":id,"ok":false,"error":"Fixture did not confirm navigation"})
                } else {
                    json!({"profile_id":id,"ok":true,"error":null})
                }
            }))
        );
        let args = [
            "fleet",
            "sync",
            "--action",
            "navigate",
            "--profile",
            ids[0],
            "--profile",
            ids[1],
            "--url",
            "http://127.0.0.1:9/fixture",
        ];
        for json_output in [false, true] {
            let before = navigation_counts(traces)?;
            let actual = cli(root, &endpoint, &args, json_output)?;
            assert_navigation_delta(
                traces,
                before,
                if json_output { "JSON CLI" } else { "human CLI" },
                &ids,
            )?;
            assert_eq!(actual.exit, 4);
            assert_eq!(serde_json::from_slice::<Value>(&actual.stdout)?, mixed);
        }
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fleet_sync","arguments":arguments}});
        let before = navigation_counts(traces)?;
        let (status, response) = client.post(&endpoint, "/api/mcp", &request)?;
        assert_navigation_delta(traces, before, "HTTP MCP", &ids)?;
        assert_eq!(status, 200);
        assert_tool(&response["result"], &mixed, 4);
        let before = navigation_counts(traces)?;
        assert_stdio(root, &endpoint, &request, &mixed, 4)?;
        assert_navigation_delta(traces, before, "stdio MCP", &ids)?;
    }
    assert_eq!(
        client
            .post(
                &endpoint,
                "/api/fleet/stop",
                &json!({"profile_ids":["owned", "confirmed"]})
            )?
            .1["exit_code"],
        0
    );
    drop(client);
    drop(repo);
    server.stop(BUDGET)?;
    drop(server);
    temporary.cleanup()?;
    Ok(())
}

fn navigation_counts(paths: [&Path; 2]) -> std::io::Result<[usize; 2]> {
    let mut counts = [0; 2];
    for (index, path) in paths.into_iter().enumerate() {
        let operations: Vec<Value> =
            serde_json::from_slice(&std::fs::read(path)?).map_err(std::io::Error::other)?;
        counts[index] = operations
            .iter()
            .filter(|entry| entry["operation"] == "page-action")
            .count();
    }
    Ok(counts)
}

fn assert_navigation_delta(
    paths: [&Path; 2],
    before: [usize; 2],
    transport: &str,
    order: &[&str; 2],
) -> TestResult {
    let after = navigation_counts(paths)?;
    for (index, profile) in ["owned", "confirmed"].into_iter().enumerate() {
        assert_eq!(
            after[index],
            before[index] + 1,
            "{transport} must submit exactly one action for {profile} in order {order:?}"
        );
    }
    Ok(())
}

fn assert_tool(result: &Value, batch: &Value, exit: i32) {
    assert_eq!(result["structuredContent"], *batch);
    assert_eq!(result["_meta"]["exitCode"], exit);
    assert_eq!(result["isError"], exit != 0);
}

fn assert_stdio(
    root: &Path,
    endpoint: &str,
    request: &Value,
    batch: &Value,
    exit: i32,
) -> TestResult {
    assert_tool(&stdio_result(root, endpoint, request)?, batch, exit);
    Ok(())
}

fn stdio_result(
    root: &Path,
    endpoint: &str,
    request: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    use numera_core::ownership::{capture::Pipe, tree::OwnedTree};
    use std::{io::Write, process::Stdio, time::Instant};
    let mut command = Command::new(env!("CARGO_BIN_EXE_numera-engine"));
    command
        .arg("--data-dir")
        .arg(root)
        .arg("mcp")
        .env("NUMERA_API_URL", endpoint)
        .env("NUMERA_API_TOKEN", TOKEN)
        .env("NUMERA_LOG_DIR", root.join("logs"))
        .env_remove("NUMERA_PASSWORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut tree = OwnedTree::spawn(&mut command)?;
    tree.child_mut()
        .stdin
        .take()
        .ok_or("No MCP input")?
        .write_all(&numera_core::mcp::encode(request)?)?;
    let mut output = Pipe::Out(tree.child_mut().stdout.take().ok_or("No MCP output")?);
    output.prepare()?;
    let deadline = Instant::now() + BUDGET;
    let mut bytes = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "MCP output timed out");
        let mut chunk = [0; 4096];
        match output.available(&mut chunk)? {
            Some(0) => break,
            Some(n) => {
                bytes.extend_from_slice(&chunk[..n]);
                assert!(bytes.len() < 128 * 1024);
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    tree.settle(Duration::from_secs(3))?;
    Ok(serde_json::from_slice::<Value>(&bytes)?["result"].take())
}
