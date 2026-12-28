//! TLS towards the local server.

use std::{io, path::Path, sync::Arc};

use tokio::net::TcpStream;
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{
        ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme,
        client::{
            WebPkiServerVerifier,
            danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
            verify_server_name,
        },
        crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature},
        pki_types::{
            CertificateDer, PrivateKeyDer, ServerName, UnixTime,
            pem::{self, PemObject},
        },
        server::ParsedCertificate,
    },
};
use tracing::debug;

use super::{Error, Options};

pub(crate) struct LocalTls {
    connector: TlsConnector,
    name: ServerName<'static>,
}

impl LocalTls {
    pub fn new(opts: &Options) -> Result<Self, Error> {
        let host = opts.local_host.as_deref().unwrap_or("localhost");
        let name = ServerName::try_from(host.to_owned())
            .map_err(|_| Error::InvalidLocalHost(host.to_owned()))?;

        let provider = Arc::new(aws_lc_rs::default_provider());
        let trust = if opts.allow_invalid_cert {
            debug!("allowing invalid certificates");
            Trust::Anything
        } else {
            Trust::from_ca_file(opts.local_ca.as_deref(), &provider)?
        };
        let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Verifier { trust, provider }));

        let config = match (&opts.local_cert, &opts.local_key) {
            _ if opts.allow_invalid_cert => builder.with_no_client_auth(),
            (None, None) => builder.with_no_client_auth(),
            (Some(cert), Some(key)) => builder.with_client_auth_cert(
                read_certs(cert)?,
                PrivateKeyDer::from_pem_file(key).map_err(|err| pem_error(key, &err))?,
            )?,
            _ => return Err(Error::IncompleteClientCert),
        };
        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
            name,
        })
    }

    pub async fn connect(&self, stream: TcpStream) -> io::Result<TlsStream<TcpStream>> {
        self.connector.connect(self.name.clone(), stream).await
    }
}

fn read_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, Error> {
    let certs = CertificateDer::pem_file_iter(path)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|err| pem_error(path, &err))?;
    if certs.is_empty() {
        return Err(pem_error(path, &pem::Error::NoItemsFound));
    }
    Ok(certs)
}

fn pem_error(path: &Path, err: &pem::Error) -> Error {
    Error::Pem {
        path: path.to_owned(),
        message: err.to_string(),
    }
}

#[derive(Debug)]
enum Trust {
    Anything,
    Roots {
        webpki: Arc<WebPkiServerVerifier>,
        /// Certificates the user listed explicitly.
        pinned: Vec<CertificateDer<'static>>,
    },
}

impl Trust {
    fn from_ca_file(ca: Option<&Path>, provider: &Arc<CryptoProvider>) -> Result<Self, Error> {
        let mut roots = RootCertStore::empty();
        let pinned = match ca {
            Some(path) => {
                let certs = read_certs(path)?;
                for cert in &certs {
                    roots.add(cert.clone())?;
                }
                certs
            }
            None => {
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                Vec::new()
            }
        };
        let webpki =
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(provider))
                .build()
                .map_err(|err| TlsError::General(err.to_string()))?;
        Ok(Self::Roots { webpki, pinned })
    }
}

#[derive(Debug)]
struct Verifier {
    trust: Trust,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        match &self.trust {
            Trust::Anything => Ok(ServerCertVerified::assertion()),
            // `openssl req -x509` marks self-signed certificates as CAs, which webpki refuses
            // as server certificates. The user vouched for this exact one, so only the name
            // is left to check.
            Trust::Roots { pinned, .. } if pinned.contains(end_entity) => {
                verify_server_name(&ParsedCertificate::try_from(end_entity)?, server_name)?;
                Ok(ServerCertVerified::assertion())
            }
            Trust::Roots { webpki, .. } => webpki.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                now,
            ),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
