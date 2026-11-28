// SPDX-License-Identifier: MIT
use super::{boolean, flag, invalid, string, strings};
use serde_json::{Map, Value};
use std::{
    io,
    net::IpAddr,
    time::{Duration, Instant},
};

fn quote(value: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(value).decode_utf8_lossy();
    let mut result = String::new();
    for byte in decoded.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'~') {
            result.push(*byte as char);
        } else {
            result.push_str(&format!("%{byte:02X}"));
        }
    }
    result
}
fn proxy_url(server: &str, credentials: Option<(&str, &str)>, socks: bool) -> String {
    let normalized = if server.contains("://") {
        server.to_owned()
    } else {
        format!("http://{server}")
    };
    let original = if socks { server } else { &normalized };
    let Ok(parsed) = reqwest::Url::parse(&normalized) else {
        return original.to_owned();
    };
    let Some((scheme, rest)) = normalized.split_once("://") else {
        return original.to_owned();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, suffix) = rest.split_at(authority_end);
    let (raw_credentials, host_port) = authority
        .rsplit_once('@')
        .map_or((None, authority), |(user, host)| (Some(user), host));
    let userinfo = match credentials {
        Some((user, password)) => {
            // Dict credentials are literal, whereas URL credentials are decoded
            // and re-encoded. Protect literal percent signs before quote().
            let user = quote(&user.replace('%', "%25"));
            if password.is_empty() {
                format!("{user}@")
            } else {
                format!("{user}:{}@", quote(&password.replace('%', "%25")))
            }
        }
        None => match raw_credentials {
            Some(value) => match value.split_once(':') {
                Some((user, password)) => format!("{}:{}@", quote(user), quote(password)),
                None => format!("{}@", quote(value)),
            },
            None => return original.to_owned(),
        },
    };
    let Some(host) = parsed.host_str() else {
        return original.to_owned();
    };
    // urllib lowercases hostnames for every scheme. URL's opaque SOCKS host
    // representation otherwise preserves the caller's case.
    let host = host.to_ascii_lowercase();
    // URL parsers erase default ports; urllib preserves an explicitly given one.
    let port = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .and_then(|(_, suffix)| suffix.strip_prefix(':'))
    } else {
        host_port.rsplit_once(':').map(|(_, port)| port)
    };
    let port = port
        .filter(|port| !port.is_empty())
        .map_or(String::new(), |port| format!(":{port}"));
    let suffix = if credentials.is_some() {
        suffix
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
    } else {
        suffix
    };
    format!("{}://{userinfo}{host}{port}{suffix}", scheme.to_lowercase())
}
pub(super) fn proxy_config(
    proxy: Option<&Value>,
) -> io::Result<(Option<Value>, Vec<String>, Option<String>)> {
    let Some(proxy) = proxy.filter(|value| !value.is_null()) else {
        return Ok((None, Vec::new(), None));
    };
    let (server, username, password, bypass) = if let Some(server) = proxy.as_str() {
        (server, None, "", None)
    } else {
        let map = proxy
            .as_object()
            .ok_or_else(|| invalid("Cloak proxy object or URL required"))?;
        (
            string(map, "server")?.unwrap_or(""),
            string(map, "username")?.filter(|value| !value.is_empty()),
            string(map, "password")?.unwrap_or(""),
            string(map, "bypass")?,
        )
    };
    let socks = server.to_ascii_lowercase().starts_with("socks5://")
        || server.to_ascii_lowercase().starts_with("socks5h://");
    let credentials = username.map(|username| (username, password));
    let url = if proxy.is_object() && socks && credentials.is_none() {
        server.to_owned()
    } else {
        proxy_url(server, credentials, socks)
    };
    if socks || username.is_some() || (proxy.is_string() && server.contains('@')) {
        let mut args = vec![format!("--proxy-server={url}")];
        if let Some(bypass) = bypass.filter(|value| !value.is_empty()) {
            args.push(format!("--proxy-bypass-list={bypass}"));
        }
        Ok((None, args, (!server.is_empty()).then_some(url)))
    } else {
        let value = if proxy.is_string() {
            serde_json::json!({"server":server})
        } else {
            proxy.clone()
        };
        let url = if server.contains("://") {
            server.to_owned()
        } else {
            format!("http://{server}")
        };
        Ok((Some(value), Vec::new(), (!server.is_empty()).then_some(url)))
    }
}

/// The original wrapper probes only when GeoIP or an explicit WebRTC `auto`
/// flag asks for an exit IP. Requests are through the selected proxy, with a
/// shared deadline; ordinary echo failure returns None as upstream does.
pub(super) async fn resolve_exit_ip(options: &Map<String, Value>) -> io::Result<Option<String>> {
    if let Some(ip) = string(options, "resolved_exit_ip")? {
        return ip
            .parse::<IpAddr>()
            .map(|_| Some(ip.to_owned()))
            .map_err(|_| invalid("Cloak resolved exit IP is invalid"));
    }
    let args = strings(options, "args")?;
    let geoip = boolean(options, "geoip", false)?;
    let auto = args.iter().any(|arg| arg == "--fingerprint-webrtc-ip=auto");
    let (_, _, proxy) = proxy_config(options.get("proxy"))?;
    let timezone = string(options, "timezone")?
        .or(string(options, "timezone_id")?)
        .or_else(|| flag(&args, &["--fingerprint-timezone"]));
    let locale =
        string(options, "locale")?.or_else(|| flag(&args, &["--lang", "--fingerprint-locale"]));
    if (!geoip && !auto)
        || (proxy.is_none() && (!geoip || (timezone.is_some() && locale.is_some())))
    {
        return Ok(None);
    }
    let seconds = std::env::var("CLOAKBROWSER_GEOIP_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(20.0);
    // Upstream accepts zero as no overall deadline. Three ten-second requests
    // still impose a bounded maximum in that case.
    let budget = if seconds <= 0.0 {
        Duration::from_secs(30)
    } else {
        Duration::from_secs_f64(seconds.min(30.0))
    };
    let deadline = Instant::now() + budget;
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none());
    if let Some(proxy) = &proxy {
        let Ok(proxy) = reqwest::Proxy::all(proxy) else {
            return Ok(None);
        };
        builder = builder.proxy(proxy);
    }
    let Ok(client) = builder.build() else {
        return Ok(None);
    };
    for url in [
        "https://api.ipify.org",
        "https://checkip.amazonaws.com",
        "https://ifconfig.me/ip",
    ] {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let response = client
            .get(url)
            .timeout(remaining.min(Duration::from_secs(10)))
            .send()
            .await;
        if let Ok(response) = response
            && response.status().is_success()
            && response
                .content_length()
                .is_none_or(|length| length <= 4096)
        {
            // Stream a bounded response rather than trust Content-Length.
            let mut response = response;
            let mut bytes = Vec::new();
            let complete = loop {
                match response.chunk().await {
                    Ok(Some(chunk)) if bytes.len() + chunk.len() <= 4096 => {
                        bytes.extend_from_slice(&chunk)
                    }
                    Ok(None) => break true,
                    _ => break false,
                }
            };
            if complete && let Ok(text) = std::str::from_utf8(&bytes) {
                let ip = text.trim();
                if ip.parse::<IpAddr>().is_ok() {
                    return Ok(Some(ip.to_owned()));
                }
            }
        }
    }
    Ok(None)
}
