use base64::{Engine, engine::general_purpose::STANDARD};
use numera_core::{
    browser::options,
    conversion,
    network::relay::{ProxyTransport, Relay},
    proxy::Proxy,
};
use rustls_pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[path = "common/tls_proxy_material.rs"]
mod tls_proxy_material;
use tls_proxy_material::{FIXTURE_KEY, LEAF, ROOT};

fn proxy(address: SocketAddr) -> io::Result<Proxy> {
    Proxy::from_record(
        &serde_json::json!({"server":format!("https://user:secret@{address}")}),
        false,
    )
    .map_err(io::Error::other)
}

async fn exchange(relay: &Relay, target: &str) -> io::Result<String> {
    let mut client = TcpStream::connect(("127.0.0.1", relay.port()?)).await?;
    client
        .write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await?;
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(4), client.read_to_string(&mut response)).await??;
    Ok(response)
}

#[test]
fn native_proxy_relay_survives_launch_option_translation() -> io::Result<()> {
    let mut profile = conversion::to_engine(
        &serde_json::json!({"id":"tls-launch", "name":"TLS launch", "os":"windows", "seed":42}),
        1000.0,
    )
    .map_err(io::Error::other)?;
    for (record, relayed) in [
        (serde_json::json!({"server":"https://127.0.0.1:1"}), true),
        (
            serde_json::json!({"server":"https://127.0.0.1:1", "username":"fixture-user", "password":"fixture-password"}),
            true,
        ),
        (
            serde_json::json!({"server":"https://fixture-user:fixture-password@127.0.0.1:1"}),
            true,
        ),
        (
            serde_json::json!({"server":"http://fixture-user:fixture-password@127.0.0.1:1"}),
            true,
        ),
        (
            serde_json::json!({"server":"http://127.0.0.1:1", "username":"fixture-user", "password":"fixture-password"}),
            true,
        ),
        (serde_json::json!({"server":"http://127.0.0.1:1"}), false),
        (serde_json::json!({"server":"socks5://127.0.0.1:1"}), false),
    ] {
        profile.proxy = Some(Proxy::from_record(&record, false).map_err(io::Error::other)?);
        let (prepared, mut relay) =
            numera_core::network::relay::proxy_transport(profile.proxy.as_ref())?;
        if record["server"]
            .as_str()
            .is_some_and(|server| server.starts_with("https://"))
        {
            assert!(
                options::build(
                    &profile,
                    "playwright",
                    "fixture-profile",
                    true,
                    &[],
                    &[],
                    None
                )
                .is_err()
            );
        }
        assert_eq!(relay.is_some(), relayed);
        let endpoint = relay.as_ref().map(Relay::url).transpose()?;
        let expected = match endpoint.as_deref() {
            Some(endpoint) => serde_json::json!({"server":endpoint}),
            None => record.clone(),
        };
        assert_eq!(prepared.as_ref(), Some(&expected));
        for backend in ["playwright", "patchright", "camoufox", "cloak"] {
            let launch = options::build(
                &profile,
                backend,
                "fixture-profile",
                true,
                &[],
                &[],
                endpoint.as_deref(),
            )?;
            assert_eq!(
                launch["proxy"], expected,
                "{backend} must preserve the selected native proxy transport"
            );
            #[cfg(feature = "native-browser")]
            if matches!(backend, "playwright" | "patchright") {
                let prepared = numera_core::browser::sdk::persistent_options(
                    launch.as_object().expect("Launch options object"),
                )?;
                let request = numera_core::browser::sdk::launch_request(
                    backend,
                    prepared.as_object().expect("Vendor options object"),
                )?;
                assert_eq!(request.options["proxy"], expected);
            }
        }
        if let Some(relay) = &mut relay {
            relay.close(Duration::from_secs(2))?;
        }
    }
    Ok(())
}

#[test]
fn https_proxy_never_sends_credentials_to_a_plaintext_listener() -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let mut relay = Relay::start(&proxy(listener.local_addr()?)?)?;
            assert_eq!(relay.transport(), ProxyTransport::Https);
            let upstream = async {
                let (mut socket, _) = listener.accept().await?;
                let mut bytes = [0; 8192];
                let size = socket.read(&mut bytes).await?;
                let received = String::from_utf8_lossy(&bytes[..size]);
                for forbidden in [
                    "CONNECT",
                    "Proxy-Authorization",
                    "user",
                    "secret",
                    "dXNlcjpzZWNyZXQ=",
                ] {
                    assert!(!received.contains(forbidden));
                }
                assert_eq!(bytes[0], 0x16, "upstream must see a TLS record first");
                socket
                    .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
                    .await
            };
            let (response, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::try_join!(exchange(&relay, "example.test:443"), upstream)
            })
            .await??;
            assert!(response.starts_with("HTTP/1.1 502"));
            assert!(
                relay
                    .last_error()
                    .is_some_and(|error| error.contains("TLS"))
            );
            relay.close(Duration::from_secs(2))
        })
}

#[test]
fn https_proxy_requires_a_trusted_certificate_before_connect() -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let cert = CertificateDer::from(STANDARD.decode(LEAF).map_err(io::Error::other)?);
            let key =
                PrivatePkcs8KeyDer::from(STANDARD.decode(FIXTURE_KEY).map_err(io::Error::other)?);
            let config = rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())
            .map_err(io::Error::other)?;
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
            let pem = format!("-----BEGIN CERTIFICATE-----\n{ROOT}\n-----END CERTIFICATE-----\n");
            for trusted in [false, true] {
                let direct = TcpListener::bind("127.0.0.1:0").await?;
                let target = direct.local_addr()?.to_string();
                let listener = TcpListener::bind("127.0.0.1:0").await?;
                let proxy = proxy(listener.local_addr()?)?;
                let mut relay = if trusted {
                    Relay::start_with_ca_pem(&proxy, pem.as_bytes())?
                } else {
                    Relay::start(&proxy)?
                };
                let upstream = async {
                    let (socket, _) = listener.accept().await?;
                    let result = acceptor.accept(socket).await;
                    if !trusted {
                        assert!(result.is_err(), "untrusted proxy completed a handshake");
                        return Ok(());
                    }
                    let mut socket = result?;
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") && request.len() < 8192 {
                        request.push(socket.read_u8().await?);
                    }
                    let request = String::from_utf8_lossy(&request);
                    assert!(request.starts_with(&format!("CONNECT {target} HTTP/1.1\r\n")));
                    assert!(
                        request.contains("\r\nProxy-Authorization: Basic dXNlcjpzZWNyZXQ=\r\n")
                    );
                    socket
                        .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                        .await?;
                    socket.shutdown().await
                };
                let (response, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::try_join!(exchange(&relay, &target), upstream)
                })
                .await??;
                assert!(response.starts_with(if trusted {
                    "HTTP/1.1 200"
                } else {
                    "HTTP/1.1 502"
                }));
                if !trusted {
                    assert!(
                        tokio::time::timeout(Duration::from_millis(50), direct.accept())
                            .await
                            .is_err()
                    );
                }
                relay.close(Duration::from_secs(2))?;
            }
            Ok(())
        })
}

#[test]
fn unavailable_https_proxy_never_falls_back_to_direct_connections() -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let closed = TcpListener::bind("127.0.0.1:0").await?;
            let proxy = proxy(closed.local_addr()?)?;
            let direct = TcpListener::bind("127.0.0.1:0").await?;
            drop(closed);
            let mut relay = Relay::start(&proxy)?;
            let response = exchange(&relay, &direct.local_addr()?.to_string()).await?;
            assert!(response.starts_with("HTTP/1.1 502"));
            assert!(
                tokio::time::timeout(Duration::from_millis(50), direct.accept())
                    .await
                    .is_err()
            );
            relay.close(Duration::from_secs(2))
        })
}
