use base64::{Engine, engine::general_purpose::STANDARD};
use numera_core::proxy::Proxy;
use rustls_pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use std::{
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinSet,
};

#[path = "tls_proxy_material.rs"]
mod material;

pub const URL: &str = "http://numera-proxy-fixture.invalid/owned";
pub const MARKER: &str = "via-native-tls-relay";

#[derive(Default)]
struct Observation {
    handshakes: AtomicUsize,
    documents: AtomicUsize,
    wrong_authentication: AtomicBool,
}

pub struct Fixture {
    address: SocketAddr,
    authenticated: bool,
    seen: Arc<Observation>,
    stop: Option<oneshot::Sender<()>>,
    done: mpsc::Receiver<io::Result<()>>,
    worker: Option<JoinHandle<()>>,
}

async fn serve(
    stream: TcpStream,
    acceptor: tokio_rustls::TlsAcceptor,
    seen: Arc<Observation>,
    authenticated: bool,
) -> io::Result<()> {
    let mut stream = acceptor.accept(stream).await?;
    seen.handshakes.fetch_add(1, Ordering::Relaxed);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= 16_384 {
            return Err(io::Error::other("TLS fixture request exceeded its bound"));
        }
        head.push(stream.read_u8().await?);
    }
    let text = std::str::from_utf8(&head).map_err(io::Error::other)?;
    let selected = text
        .lines()
        .next()
        .is_some_and(|line| line.split_whitespace().take(2).eq(["GET", URL]));
    let supplied = text
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("proxy-authorization"))
        .map(|(_, value)| value.trim());
    let expected = authenticated
        .then(|| format!("Basic {}", STANDARD.encode("fixture-user:fixture-password")));
    if selected && supplied != expected.as_deref() {
        seen.wrong_authentication.store(true, Ordering::Release);
    }
    let (status, body) = if selected {
        seen.documents.fetch_add(1, Ordering::Release);
        (
            "200 OK",
            format!(
                "<!doctype html><meta charset=utf-8><title>TLS fixture</title><p id=proxy-proof>{MARKER}</p>"
            ),
        )
    } else {
        // Do not forward background traffic or resolve arbitrary destinations.
        (
            "502 Bad Gateway",
            "Controlled fixture destination only".into(),
        )
    };
    stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await?;
    stream.shutdown().await
}

impl Fixture {
    pub fn new(authenticated: bool) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(
                STANDARD.decode(material::LEAF).map_err(io::Error::other)?,
            )],
            PrivatePkcs8KeyDer::from(
                STANDARD
                    .decode(material::FIXTURE_KEY)
                    .map_err(io::Error::other)?,
            )
            .into(),
        )
        .map_err(io::Error::other)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let seen = Arc::new(Observation::default());
        let worker_seen = seen.clone();
        let (stop, mut stopped) = oneshot::channel();
        let (completed, done) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = (|| {
                tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
                    let listener = TcpListener::from_std(listener)?;
                    let deadline = tokio::time::sleep(Duration::from_secs(90));
                    tokio::pin!(deadline);
                    let mut clients = JoinSet::new();
                    let result = loop {
                        tokio::select! {
                            _ = &mut stopped => break Ok(()),
                            _ = &mut deadline => break Err(io::Error::new(io::ErrorKind::TimedOut,"TLS fixture wall deadline")),
                            Some(result) = clients.join_next(), if !clients.is_empty() => {
                                if result.is_err() { break Err(io::Error::other("TLS fixture client task panicked")); }
                            }
                            connection = listener.accept(), if clients.len() < 16 => {
                                let (stream, _) = match connection { Ok(connection) => connection, Err(error) => break Err(error) };
                                let acceptor = acceptor.clone();
                                let seen = worker_seen.clone();
                                clients.spawn(async move {
                                    // Browsers may abandon incidental preconnections. Only a
                                    // completed TLS request plus its rendered document proves success.
                                    let _ = tokio::time::timeout(Duration::from_secs(5), serve(stream, acceptor, seen, authenticated)).await;
                                });
                            }
                        }
                    };
                    clients.abort_all();
                    while clients.join_next().await.is_some() {}
                    result
                })
            })();
            let _ = completed.send(result);
        });
        Ok(Self {
            address,
            authenticated,
            seen,
            stop: Some(stop),
            done,
            worker: Some(worker),
        })
    }

    pub fn proxy(&self) -> io::Result<Proxy> {
        let mut record = serde_json::json!({"server":format!("https://{}",self.address)});
        if self.authenticated {
            record["username"] = "fixture-user".into();
            record["password"] = "fixture-password".into();
        }
        Proxy::from_record(&record, false).map_err(io::Error::other)
    }

    pub fn ca_pem(&self) -> String {
        format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            material::ROOT
        )
    }

    pub fn verify(&self) {
        let documents = self.seen.documents.load(Ordering::Acquire);
        assert!(
            documents > 0,
            "The controlled proxy document never arrived over TLS"
        );
        assert!(self.seen.handshakes.load(Ordering::Relaxed) >= documents);
        assert!(
            !self.seen.wrong_authentication.load(Ordering::Acquire),
            "Proxy authentication differed from the explicit fixture mode"
        );
    }

    pub fn finish(&mut self) -> io::Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if self.worker.is_some() {
            let result = self
                .done
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "TLS fixture worker did not settle")
                })?;
            self.worker
                .take()
                .expect("Owned TLS fixture worker")
                .join()
                .map_err(|_| io::Error::other("TLS fixture worker panicked"))?;
            result?;
        }
        Ok(())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.finish().is_err() {
            eprintln!("Controlled TLS fixture did not settle; refusing an unowned test worker");
            std::process::exit(1);
        }
    }
}
