//! A loopback relay owns its runtime, connections and shutdown acknowledgement.
use super::{dns::SystemDns, relay_http, relay_protocol};
#[path = "relay_tls.rs"]
mod tls;
#[cfg(test)]
#[path = "relay_tls_tests.rs"]
mod tls_tests;
use crate::proxy::Proxy;
use reqwest::Url;
use std::{
    io,
    net::SocketAddr,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinSet,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProxyTransport {
    Http,
    Https,
    Socks4,
    Socks4a,
    Socks5,
    Socks5h,
}
impl ProxyTransport {
    pub(super) fn from_scheme(scheme: &str) -> io::Result<Self> {
        match scheme {
            "http" => Ok(Self::Http),
            "https" => Ok(Self::Https),
            "socks4" => Ok(Self::Socks4),
            "socks4a" => Ok(Self::Socks4a),
            "socks5" => Ok(Self::Socks5),
            "socks" | "socks5h" => Ok(Self::Socks5h),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported upstream proxy transport",
            )),
        }
    }

    pub fn scheme(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::Socks4 => "socks4",
            Self::Socks4a => "socks4a",
            Self::Socks5 => "socks5",
            Self::Socks5h => "socks5h",
        }
    }
}

pub(super) trait ProxyStream:
    tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send
{
}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> ProxyStream for T {}

pub(super) struct Upstream {
    transport: ProxyTransport,
    tls: Option<tls::UpstreamTls>,
    host: String,
    port: u16,
    pub(super) user: Option<String>,
    pub(super) password: Option<String>,
    dns: SystemDns,
    last_error: Arc<Mutex<Option<String>>>,
}
impl Upstream {
    pub(super) fn failed(&self, error: &io::Error) {
        if let Ok(mut last) = self.last_error.lock() {
            *last = Some(
                error
                    .to_string()
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(180)
                    .collect(),
            );
        }
    }
    pub(super) fn socks(&self) -> bool {
        !matches!(self.transport, ProxyTransport::Http | ProxyTransport::Https)
    }
    async fn connect(&self) -> io::Result<TcpStream> {
        let addresses = match self.host.parse::<std::net::IpAddr>() {
            Ok(address) => vec![address],
            Err(_) => self.dns.lookup(&self.host).await?,
        };
        let mut last = None;
        for address in addresses {
            match TcpStream::connect(SocketAddr::new(address, self.port)).await {
                Ok(stream) => return Ok(stream),
                Err(error) => last = Some(error),
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("Proxy host does not resolve")))
    }
    pub(super) async fn open(&self, host: &str, port: u16) -> io::Result<Box<dyn ProxyStream>> {
        let mut stream = self.connect().await?;
        match self.transport {
            ProxyTransport::Https => {
                let tls = self
                    .tls
                    .as_ref()
                    .ok_or_else(|| io::Error::other("HTTPS proxy TLS is not configured"))?;
                return Ok(Box::new(tls.connect(stream).await?));
            }
            ProxyTransport::Socks4 | ProxyTransport::Socks4a => {
                relay_protocol::socks4(&mut stream, host, port, self.user.as_deref()).await?
            }
            ProxyTransport::Socks5 | ProxyTransport::Socks5h => {
                relay_protocol::socks5(
                    &mut stream,
                    host,
                    port,
                    self.user.as_deref(),
                    self.password.as_deref(),
                )
                .await?
            }
            ProxyTransport::Http => {}
        }
        Ok(Box::new(stream))
    }
}

pub struct Relay {
    address: SocketAddr,
    transport: ProxyTransport,
    stop: Option<oneshot::Sender<()>>,
    completion: mpsc::Receiver<io::Result<()>>,
    worker: Option<JoinHandle<()>>,
    last_error: Arc<Mutex<Option<String>>>,
}

/// HTTPS and authenticated proxies use the native loopback relay.
pub fn proxy_transport(
    proxy: Option<&Proxy>,
) -> io::Result<(Option<serde_json::Value>, Option<Relay>)> {
    let Some(proxy) = proxy else {
        return Ok((None, None));
    };
    let options = proxy.to_playwright();
    let url = proxy_url(proxy)?;
    let transport = ProxyTransport::from_scheme(url.scheme())?;
    if transport != ProxyTransport::Https
        && url.username().is_empty()
        && url.password().is_none()
        && options.get("username").is_none()
        && options.get("password").is_none()
    {
        return Ok((Some(options), None));
    }
    let relay = Relay::start(proxy)?;
    Ok((
        Some(serde_json::json!({"server":relay.url()?})),
        Some(relay),
    ))
}
pub(super) fn proxy_url(proxy: &Proxy) -> io::Result<Url> {
    let raw = std::borrow::Cow::from(proxy.server.as_str());
    let server = if raw.contains("://") {
        raw
    } else {
        format!("http://{raw}").into()
    };
    Url::parse(&server)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad upstream proxy address"))
}

pub(crate) fn credentials(
    proxy: &Proxy,
    url: &Url,
) -> io::Result<(Option<String>, Option<String>)> {
    let record = proxy.to_record();
    let resolve = |name: &str, inline: Option<&str>| match (
        record[name].as_str().filter(|value| !value.is_empty()),
        inline,
    ) {
        (Some(value), _) => Ok(Some(value.to_owned())),
        (None, Some(value)) => percent_encoding::percent_decode_str(value)
            .decode_utf8()
            .map(|value| Some(value.into_owned()))
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Proxy credentials are not UTF-8",
                )
            }),
        (None, None) => Ok(None),
    };
    Ok((
        resolve(
            "username",
            Some(url.username()).filter(|user| !user.is_empty()),
        )?,
        resolve("password", url.password())?,
    ))
}

impl Relay {
    pub fn start(proxy: &Proxy) -> io::Result<Self> {
        Self::start_configured(proxy, None, || SystemDns::new(Duration::from_secs(15)))
    }

    pub fn start_with_ca_pem(proxy: &Proxy, pem: &[u8]) -> io::Result<Self> {
        Self::start_configured(proxy, Some(pem), || SystemDns::new(Duration::from_secs(15)))
    }

    fn start_configured(
        proxy: &Proxy,
        ca_pem: Option<&[u8]>,
        initialize: impl FnOnce() -> io::Result<SystemDns>,
    ) -> io::Result<Self> {
        let url = proxy_url(proxy)?;
        let transport = ProxyTransport::from_scheme(url.scheme())?;
        let (user, password) = credentials(proxy, &url)?;
        if matches!(transport, ProxyTransport::Socks4 | ProxyTransport::Socks4a)
            && password
                .as_ref()
                .is_some_and(|password| !password.is_empty())
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "SOCKS4 has no password in the protocol, so a SOCKS4 proxy with a password cannot be used anywhere — use SOCKS5 for this one.",
            ));
        }
        let host = url
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "upstream proxy address needs a host and a port",
                )
            })?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let authority = proxy
            .server
            .split_once("://")
            .map_or(proxy.server.as_str(), |(_, tail)| tail)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let explicit_port = if let Some(bracketed) = authority.strip_prefix('[') {
            bracketed
                .split_once(']')
                .and_then(|(_, tail)| tail.strip_prefix(':'))
        } else {
            authority.rsplit_once(':').map(|(_, port)| port)
        };
        let port = explicit_port
            .and_then(|port| port.parse::<u16>().ok())
            .filter(|port| *port > 0)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "upstream proxy address needs a host and a port",
                )
            })?;
        let tls = if transport == ProxyTransport::Https {
            Some(tls::UpstreamTls::new(&host, ca_pem)?)
        } else {
            None
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        // Hickory construction is lazy; initialize before any worker/runtime exists.
        // A system-configuration error cannot orphan a thread or drop a runtime here.
        let dns = initialize()?;
        let (stop, mut stopped) = oneshot::channel();
        let (done, completion) = mpsc::sync_channel(1);
        let (ready, readiness) = mpsc::sync_channel(1);
        let last_error = Arc::new(Mutex::new(None));
        let errors = last_error.clone();
        let worker = thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = done.send(Err(error));
                    return;
                }
            };
            let result = runtime.block_on(async {
                let listener = TcpListener::from_std(listener)?;
                let upstream = Arc::new(Upstream { transport, tls, host, port, user, password,
                    dns, last_error: errors });
                ready.send(()).map_err(|_| io::Error::other("Relay startup owner disappeared"))?;
                let mut tasks = JoinSet::new();
                let outcome = loop {
                    tokio::select! {
                        biased;
                        _ = &mut stopped => break Ok(()),
                        finished = tasks.join_next(), if !tasks.is_empty() => {
                            if finished.is_some_and(|result| result.is_err()) {
                                break Err(io::Error::other("Relay connection task failed"));
                            }
                        },
                        accepted = listener.accept(), if tasks.len() < 64 => {
                            match accepted {
                                Ok((client, _)) => {
                                    let upstream = upstream.clone();
                                    tasks.spawn(async move { relay_http::serve(client, upstream).await });
                                },
                                Err(error) => break Err(error),
                            }
                        }
                    }
                };
                drop(listener);
                tasks.shutdown().await;
                outcome
            });
            drop(runtime);
            let _ = done.send(result);
        });
        let mut relay = Self {
            address,
            transport,
            stop: Some(stop),
            completion,
            worker: Some(worker),
            last_error,
        };
        if readiness.recv_timeout(Duration::from_secs(15)).is_err() {
            relay.close(Duration::from_secs(5))?;
            return Err(io::Error::other("Native relay did not become ready"));
        }
        Ok(relay)
    }
    pub fn transport(&self) -> ProxyTransport {
        self.transport
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|last| last.clone())
    }
    pub fn port(&self) -> io::Result<u16> {
        if self.stop.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "the relay is not running",
            ));
        }
        Ok(self.address.port())
    }
    pub fn url(&self) -> io::Result<String> {
        self.port()?;
        Ok(format!("http://{}", self.address))
    }
    pub fn close(&mut self, budget: Duration) -> io::Result<()> {
        if self.worker.is_none() {
            return Ok(());
        }
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let outcome = match self.completion.recv_timeout(budget) {
            Ok(outcome) => outcome,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Relay shutdown remains unverified; owner retained",
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other(
                "Relay worker ended without shutdown acknowledgement",
            )),
        };
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| io::Error::other("Relay worker panicked"))?;
        }
        outcome
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        if let Err(error) = self.close(Duration::from_secs(5)) {
            eprintln!("Native relay cleanup remains unverified: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initialization_failure_on_entered_runtime_returns_error_before_worker_birth()
    -> io::Result<()> {
        let proxy = Proxy::from_record(
            &serde_json::json!({
                "server":"http://127.0.0.1:9","username":"fixture","password":null,"country":null
            }),
            false,
        )
        .map_err(io::Error::other)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let caller = thread::current().id();
        let (observed, observation) = mpsc::sync_channel(1);
        let result = runtime.block_on(async {
            Relay::start_configured(&proxy, None, move || {
                observed
                    .send(thread::current().id())
                    .map_err(io::Error::other)?;
                Err(io::Error::other("Fixture DNS initialization failure"))
            })
        });
        drop(runtime);
        let error = result
            .err()
            .ok_or_else(|| io::Error::other("Failed DNS initialized relay"))?;
        assert_eq!(error.to_string(), "Fixture DNS initialization failure");
        assert_eq!(
            caller,
            observation
                .recv_timeout(Duration::from_secs(1))
                .map_err(io::Error::other)?
        );
        Ok(())
    }

    #[test]
    fn failed_shutdown_retains_worker_until_a_bounded_retry_joins_it() -> io::Result<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let (stop, stopped) = oneshot::channel::<()>();
        let (done, completion) = mpsc::sync_channel(1);
        let (release, released) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let outcome = released
                .recv_timeout(Duration::from_secs(2))
                .map_err(io::Error::other);
            drop(listener);
            drop(stopped);
            let _ = done.send(outcome);
        });
        let mut relay = Relay {
            address,
            transport: ProxyTransport::Http,
            stop: Some(stop),
            completion,
            worker: Some(worker),
            last_error: Arc::new(Mutex::new(None)),
        };
        let error = relay
            .close(Duration::ZERO)
            .expect_err("Unreleased worker reported settled");
        let retained = relay.worker.is_some();
        assert_eq!(
            relay
                .port()
                .expect_err("Closing relay exposed its port")
                .kind(),
            io::ErrorKind::NotConnected
        );
        assert_eq!(
            relay
                .url()
                .expect_err("Closing relay exposed its URL")
                .to_string(),
            "the relay is not running"
        );
        release.send(()).map_err(io::Error::other)?;
        relay.close(Duration::from_secs(2))?;
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(retained, "Failed cleanup discarded worker");
        assert!(relay.worker.is_none());
        relay.close(Duration::from_secs(1))?;
        Ok(())
    }
}
