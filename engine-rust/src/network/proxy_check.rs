use super::{builder, failure, get};
use crate::proxy_metadata::profile_entry;
pub(crate) use crate::proxy_metadata::with_country_metadata;
use crate::{
    conversion::{truth, value_text},
    pool,
};
use reqwest::{
    Client, Url,
    header::{HeaderMap, HeaderValue, USER_AGENT},
};
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant},
};

const ECHO: [&str; 3] = [
    "https://ipapi.co/json/",
    "https://ipwho.is/",
    "https://api.ipify.org/?format=json",
];

fn proxy_client(proxy: &Value, budget: Duration) -> io::Result<Client> {
    let user = proxy["user"].as_str().filter(|user| !user.is_empty());
    let host = proxy["host"]
        .as_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Proxy host is not text"))?;
    let port = value_text(&proxy["port"]);
    let address = pool::server_url("HTTP", host, &port)?;
    let mut transport = reqwest::Proxy::all(address).map_err(failure)?;
    if let Some(user) = user {
        transport = transport.basic_auth(user, proxy["pass"].as_str().unwrap_or(""));
    }
    builder(budget)?.proxy(transport).build().map_err(failure)
}

fn decode(bytes: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(bytes);
    let text = pool::trim(&text);
    let data: Value = serde_json::from_str(text).unwrap_or_else(|_| json!({"ip":text}));
    let object = data.as_object()?;
    let choose = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| object.get(*key).filter(|value| truth(value)))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let ip = choose(&["ip", "query", "IPv4"]);
    if !truth(&ip) {
        return None;
    }
    let mut result = json!({"ok":true,"ip":ip,"country":choose(&["country_code", "country", "countryCode"]),"city":object.get("city").unwrap_or(&Value::Null)});
    if let Some(name) = ["country_name", "countryName", "country"]
        .into_iter()
        .filter_map(|key| object.get(key).and_then(Value::as_str))
        .find(|name| name.len() > 2)
    {
        result["country_name"] = name.into();
    }
    Some(result)
}

#[cfg(test)]
#[test]
fn fills_missing_country_names_without_overwriting_upstream_names() {
    for (code, name) in [
        ("us", "United States"),
        ("DE", "Germany"),
        ("NL", "Netherlands"),
        ("JP", "Japan"),
        ("SG", "Singapore"),
    ] {
        let result = with_country_metadata(json!({"country": code, "country_name": null}));
        assert_eq!(result["country_name"], name);
    }
    let result = with_country_metadata(
        json!({"country": "GB", "country_name": "United Kingdom of Great Britain and Northern Ireland"}),
    );
    assert_eq!(
        result["country_name"],
        "United Kingdom of Great Britain and Northern Ireland"
    );
    let result = with_country_metadata(json!({"country": "AQ"}));
    assert!(result["country_name"].is_null());
    assert_ne!(result["country_flag"], "--");
}

pub async fn check(proxy: &Value, budget: Duration) -> Value {
    #[cfg(feature = "test-support")]
    if let Some(result) = testing::replacement(proxy) {
        return with_country_metadata(result);
    }
    with_country_metadata(check_at(proxy, budget, &ECHO).await)
}

pub(crate) async fn check_at(proxy: &Value, budget: Duration, endpoints: &[&str]) -> Value {
    let started = Instant::now();
    let kind = proxy["type"].as_str().unwrap_or("").to_ascii_uppercase();
    let relay = if !matches!(kind.as_str(), "" | "HTTP") {
        let model = crate::proxy::Proxy::from_record(
            &json!({
                "server":match pool::server_url(&kind,proxy["host"].as_str().unwrap_or(""), &value_text(&proxy["port"])) {
                    Ok(server) => server,
                    Err(error) => return json!({"ok":false,"error":error.to_string()}),
                }, "username":proxy["user"],"password":proxy["pass"],"country":null
            }),
            false,
        );
        let model = match model {
            Ok(model) => model,
            Err(error) => return json!({"ok":false,"error":error.to_string()}),
        };
        match super::relay::Relay::start(&model) {
            Ok(relay) => Some(relay),
            Err(error) => return json!({"ok":false,"error":error.to_string()}),
        }
    } else {
        None
    };
    let selected = if let Some(relay) = &relay {
        let port = match relay.port() {
            Ok(port) => port,
            Err(error) => return json!({"ok":false,"error":error.to_string()}),
        };
        json!({"type":"HTTP","host":"127.0.0.1","port":port})
    } else {
        proxy.clone()
    };
    let mut result = check_client(&selected, budget, endpoints, started).await;
    if let Some(mut relay) = relay {
        result["transport"] = relay.transport().scheme().into();
        if !truth(&result["ok"])
            && let Some(error) = relay.last_error()
        {
            result["error"] = error.into();
        }
        if let Err(error) = relay.close(Duration::from_secs(5)) {
            return json!({"ok":false,"error":error.to_string()});
        }
        result
    } else {
        result
    }
}

async fn check_client(
    proxy: &Value,
    budget: Duration,
    endpoints: &[&str],
    started: Instant,
) -> Value {
    let client = match proxy_client(proxy, budget) {
        Ok(client) => client,
        Err(error) => return json!({"ok":false,"error":error.to_string()}),
    };
    let mut last = None;
    for endpoint in endpoints {
        let url = match Url::parse(endpoint) {
            Ok(url) => url,
            Err(_) => return json!({"ok":false,"error":"IP service URL is invalid"}),
        };
        let headers = HeaderMap::from_iter([(
            USER_AGENT,
            HeaderValue::from_static("numera-proxy-check/1.0"),
        )]);
        match get(&client, url, headers, 1024 * 1024).await {
            Ok(bytes) => {
                if let Some(mut result) = decode(&bytes) {
                    result["latencyMs"] = (started.elapsed().as_millis() as u64).into();
                    return result;
                }
            }
            Err(error) => {
                last = Some(
                    error
                        .to_string()
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(140)
                        .collect::<String>(),
                )
            }
        }
    }
    json!({"ok":false,"error":last.filter(|error| !error.is_empty()).unwrap_or_else(|| "no IP service answered".into())})
}

pub fn exit_country(proxy: &crate::proxy::Proxy) -> io::Result<Option<String>> {
    let result = check_sync(&profile_entry(proxy)?, Duration::from_secs(10))?;
    Ok(result["country"]
        .as_str()
        .filter(|country| !country.is_empty())
        .map(|country| country.to_uppercase().chars().take(2).collect()))
}

pub fn check_sync(proxy: &Value, budget: Duration) -> io::Result<Value> {
    let run = || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(runtime.block_on(check(proxy, budget)))
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|scope| {
            scope
                .spawn(run)
                .join()
                .map_err(|_| io::Error::other("Native proxy worker panicked"))?
        })
    } else {
        run()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_proxy_adaptation_retains_explicit_default_ports()
    -> Result<(), Box<dyn std::error::Error>> {
        for (server, kind, host, port) in [
            ("http://proxy.test:80", "HTTP", "proxy.test", 80),
            ("https://proxy.test:443", "HTTPS", "proxy.test", 443),
            ("proxy.test:8080", "HTTP", "proxy.test", 8080),
            ("http://proxy.test", "HTTP", "proxy.test", 0),
            ("http://[2001:db8::1]:80", "HTTP", "2001:db8::1", 80),
            ("socks5://proxy.test:1080", "SOCKS5", "proxy.test", 1080),
            ("socks4a://proxy.test:1080", "SOCKS4A", "proxy.test", 1080),
            ("socks5h://proxy.test:1080", "SOCKS5H", "proxy.test", 1080),
        ] {
            let proxy = crate::proxy::Proxy::from_record(
                &json!({"server":server,"username":"user","password":"synthetic","country":null}),
                false,
            )?;
            assert_eq!(
                profile_entry(&proxy)?,
                json!({"type":kind,"host":host,"port":port,"user":"user","pass":"synthetic"})
            );
        }
        Ok(())
    }

    #[test]
    fn echo_policy_preserves_source_keys_truth_and_utf8_replacement() {
        assert_eq!(
            decode(br#"{"query":"192.0.2.1","countryCode":"DE","city":null}"#),
            Some(json!({"ok":true,"ip":"192.0.2.1","country":"DE","city":null}))
        );
        assert_eq!(
            decode(b" 192.0.2.2\n"),
            Some(json!({"ok":true,"ip":"192.0.2.2","country":null,"city":null}))
        );
        assert_eq!(decode(b"[]"), None);
        assert_eq!(decode(br#"{"ip":""}"#), None);
    }
}

#[cfg(feature = "test-support")]
pub mod testing {
    use super::*;
    use std::{
        cell::RefCell,
        sync::{Arc, Mutex},
    };
    type Checker = Arc<Mutex<Box<dyn FnMut(&Value) -> Value + Send>>>;
    thread_local! {static CHECKER:RefCell<Option<Checker>>=const{RefCell::new(None)};}
    struct Restore(Option<Checker>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CHECKER.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    pub fn with_checker<T>(
        checker: impl FnMut(&Value) -> Value + Send + 'static,
        operation: impl FnOnce() -> T,
    ) -> T {
        let old = CHECKER.with(|slot| slot.replace(Some(Arc::new(Mutex::new(Box::new(checker))))));
        let _restore = Restore(old);
        operation()
    }
    pub(super) fn replacement(proxy: &Value) -> Option<Value> {
        CHECKER
            .with(|slot| slot.borrow().clone())
            .map(|check| check.lock().expect("native test checker lock")(proxy))
    }
    pub async fn check_at(proxy: &Value, budget: Duration, endpoints: &[&str]) -> Value {
        super::check_at(proxy, budget, endpoints).await
    }
}

#[cfg(test)]
#[test]
fn flags_require_an_assigned_iso_code() {
    for (input, code, flag) in [
        (Some("us"), Some("US"), "\u{1F1FA}\u{1F1F8}"),
        (Some("DE"), Some("DE"), "\u{1F1E9}\u{1F1EA}"),
        (Some("NL"), Some("NL"), "\u{1F1F3}\u{1F1F1}"),
        (Some("JP"), Some("JP"), "\u{1F1EF}\u{1F1F5}"),
        (Some("ZZ"), None, "--"),
        (Some("USA"), None, "--"),
        (None, None, "--"),
    ] {
        let result = with_country_metadata(json!({"country":input}));
        assert_eq!(result["country_code"].as_str(), code);
        assert_eq!(result["country_flag"], flag);
    }
}
