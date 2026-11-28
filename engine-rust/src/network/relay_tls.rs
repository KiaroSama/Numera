use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};
use rustls_pki_types::{CertificateDer, ServerName, pem::PemObject};
use std::{
    io,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::net::TcpStream;
use tokio_rustls::{TlsConnector, client::TlsStream};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CA_PEM_BYTES: usize = 1024 * 1024;

pub(super) struct UpstreamTls {
    connector: TlsConnector,
    name: ServerName<'static>,
}

fn system_roots() -> &'static RootCertStore {
    static ROOTS: OnceLock<RootCertStore> = OnceLock::new();
    ROOTS.get_or_init(|| {
        let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        roots
    })
}

impl UpstreamTls {
    pub(super) fn new(host: &str, pem: Option<&[u8]>) -> io::Result<Self> {
        let name = ServerName::try_from(host.to_owned()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "HTTPS proxy hostname or IP is invalid",
            )
        })?;
        let mut roots = system_roots().clone();
        if let Some(pem) = pem {
            add_roots(&mut roots, pem)?;
        } else if let Some(path) = std::env::var_os("NUMERA_HTTPS_PROXY_CA_PEM") {
            use std::io::Read;
            let mut pem = Vec::new();
            std::fs::File::open(path)
                .and_then(|file| file.take(MAX_CA_PEM_BYTES as u64 + 1).read_to_end(&mut pem))
                .map_err(|error| {
                    io::Error::new(error.kind(), "Cannot read configured HTTPS proxy CA")
                })?;
            add_roots(&mut roots, &pem)?;
        }
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
            name,
        })
    }

    pub(super) async fn connect(&self, stream: TcpStream) -> io::Result<TlsStream<TcpStream>> {
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            self.connector.connect(self.name.clone(), stream),
        )
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTPS proxy TLS handshake timed out",
            )
        })?
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                "HTTPS proxy TLS handshake or certificate validation failed",
            )
        })
    }
}

fn invalid_ca() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Configured HTTPS proxy CA PEM is invalid",
    )
}

fn add_roots(roots: &mut RootCertStore, pem: &[u8]) -> io::Result<()> {
    if pem.len() > MAX_CA_PEM_BYTES {
        return Err(invalid_ca());
    }
    let mut count = 0;
    for cert in CertificateDer::pem_slice_iter(pem) {
        roots
            .add(cert.map_err(|_| invalid_ca())?)
            .map_err(|_| invalid_ca())?;
        count += 1;
    }
    if count == 0 {
        return Err(invalid_ca());
    }
    Ok(())
}
