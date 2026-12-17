#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use app::http::middleware::{CacheJobTokenVerifier, TAILSCALE_USER_LOGIN_HEADER};
use app::http::surfaces::build_container_router_with_cache;
use app::models::{CacheEntry, CacheEntryStatus, Repository, WorkflowJob};
use app::services::DaemonRuntime;
use app::services::cache::{BlobCapabilityScope, CacheProxyHook, CacheService};
use app::services::proxy::{
    ContainerProxyState, EgressPolicy, HostAllowlist, InterceptContext, InterceptDisposition, ProxyCaService,
    ProxyHook, ProxyHookChain, UpstreamResolver, WiretapDirection, WiretapHandle, build_upstream_tls_config_with_roots,
    full_body, serve_container_surface,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::{HeaderMap, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1 as client_http1;
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use laravel::crypt::{Cipher, Encrypter};
use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SanType,
};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tachyon_shared::{CachePruneRequest, CachePruneResponse, CacheStatsResponse};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use uuid::Uuid;

use crate::common::{self, TestAppOptions};

struct MapResolver {
    hosts: HashMap<String, SocketAddr>,
}

impl UpstreamResolver for MapResolver {
    fn resolve(
        &self,
        host: String,
        _port: u16,
    ) -> Pin<Box<dyn std::future::Future<Output = std::io::Result<Vec<SocketAddr>>> + Send + '_>> {
        let addr = self.hosts.get(&host).copied();
        Box::pin(async move {
            match addr {
                Some(sa) => Ok(vec![sa]),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("unmapped host `{host}`"),
                )),
            }
        })
    }
}

struct MockUpstream {
    addr: SocketAddr,
    root_ca_der: CertificateDer<'static>,
    hits: Arc<AtomicUsize>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_mock_upstream(hostnames: &[&str]) -> MockUpstream {
    let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("ca key");
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Mock Cache Upstream CA");
    ca_params.distinguished_name = dn;
    let ca_cert = ca_params.self_signed(&ca_key).expect("self signed ca");
    let root_ca_der = ca_cert.der().clone();
    let issuer = Issuer::new(ca_params, ca_key);

    let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("leaf key");
    let mut leaf_params = CertificateParams::default();
    leaf_params.is_ca = IsCa::NoCa;
    leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf_params.subject_alt_names = hostnames
        .iter()
        .map(|h| SanType::DnsName((*h).to_owned().try_into().expect("dns")))
        .collect();
    let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer).expect("sign leaf");

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut server_cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf_cert.der().clone(), root_ca_der.clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
        )
        .expect("server cfg");
    server_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind mock upstream");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_for_task = Arc::clone(&hits);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            let hits = Arc::clone(&hits_for_task);
            tokio::spawn(async move {
                let Ok(tls_stream) = acceptor.accept(stream).await else {
                    return;
                };
                let svc = service_fn(move |req: Request<Incoming>| {
                    let hits = Arc::clone(&hits);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let path = req.uri().path().to_owned();
                        let body = req.into_body().collect().await.expect("collect upstream").to_bytes();
                        let resp_json = serde_json::json!({
                            "upstream": true,
                            "path": path,
                            "echo_len": body.len(),
                        });
                        let resp = Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "application/json")
                            .body(full_body(serde_json::to_vec(&resp_json).expect("json")))
                            .expect("resp");
                        Ok::<_, Infallible>(resp)
                    }
                });
                let _ = server_http1::Builder::new()
                    .serve_connection(TokioIo::new(tls_stream), svc)
                    .await;
            });
        }
    });

    MockUpstream {
        addr,
        root_ca_der,
        hits,
        handle,
    }
}

async fn send_raw_connect(proxy_addr: SocketAddr, authority: &str, token: &str) -> TcpStream {
    let mut stream = TcpStream::connect(proxy_addr).await.expect("connect proxy");
    let auth = format!("Basic {}", STANDARD.encode(format!("tachyon:{token}")));
    let req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Authorization: {auth}\r\n\r\n");
    stream.write_all(req.as_bytes()).await.expect("write CONNECT");

    let mut raw = Vec::new();
    let mut byte = [0_u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        let n = stream.read(&mut byte).await.expect("read CONNECT header");
        assert!(n > 0, "unexpected EOF on CONNECT");
        raw.push(byte[0]);
    }
    let header_text = String::from_utf8(raw).expect("utf8");
    assert!(
        header_text.starts_with("HTTP/1.1 200"),
        "expected 200 on CONNECT, got:\n{header_text}"
    );
    stream
}

async fn open_bumped_http1_client(
    proxy_addr: SocketAddr,
    host: &str,
    token: &str,
    proxy_ca_der: CertificateDer<'static>,
) -> client_http1::SendRequest<Full<Bytes>> {
    let upgraded = send_raw_connect(proxy_addr, &format!("{host}:443"), token).await;
    let mut roots = RootCertStore::empty();
    roots.add(proxy_ca_der).expect("add proxy ca");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut client_cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let connector = TlsConnector::from(Arc::new(client_cfg));
    let server_name = ServerName::try_from(host.to_owned()).expect("sni");
    let tls_stream = connector.connect(server_name, upgraded).await.expect("client tls");
    let (sender, conn) = client_http1::handshake(TokioIo::new(tls_stream))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    sender
}

async fn send_bumped_request(
    sender: &mut client_http1::SendRequest<Full<Bytes>>,
    host: &str,
    method: Method,
    path_and_query: &str,
    headers: Vec<(&str, &str)>,
    body: Bytes,
) -> (StatusCode, HeaderMap, Bytes) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path_and_query)
        .header(header::HOST, host);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = builder.body(Full::new(body)).expect("build req");
    let resp = sender.send_request(req).await.expect("send bumped request");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let resp_bytes = resp.into_body().collect().await.expect("collect resp").to_bytes();
    (status, resp_headers, resp_bytes)
}

/// Downstream T-11 wiretap hook verifying non-cache paths still reach hooks after `CacheProxyHook`.
struct DownstreamArtifactTapHook {
    wiretap: WiretapHandle,
}

impl ProxyHook for DownstreamArtifactTapHook {
    fn decide(&self, ctx: &InterceptContext) -> InterceptDisposition {
        if ctx.uri.path().contains("ArtifactService") {
            InterceptDisposition::TapAndPassThrough(self.wiretap.clone())
        } else {
            InterceptDisposition::PassThrough
        }
    }
}

struct CacheProxyHarness {
    app: laravel::Application,
    proxy_addr: SocketAddr,
    proxy_ca_der: CertificateDer<'static>,
    verifier: CacheJobTokenVerifier,
    cache: CacheService,
    upstream: MockUpstream,
    client: reqwest::Client,
    shutdown_tx: watch::Sender<bool>,
    server_handle: tokio::task::JoinHandle<std::io::Result<()>>,
    temp_dirs: Vec<std::path::PathBuf>,
    db_path: std::path::PathBuf,
}

impl Drop for CacheProxyHarness {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.server_handle.abort();
        for dir in &self.temp_dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
        let _ = std::fs::remove_file(&self.db_path);
        let _ = std::fs::remove_file(self.db_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(self.db_path.with_extension("sqlite-shm"));
    }
}

async fn spawn_cache_proxy_harness(extra_hook: Option<Arc<dyn ProxyHook>>) -> CacheProxyHarness {
    let (db_url, db_path) = common::unique_sqlite_url("cache-server");
    let cache_dir = std::env::temp_dir().join(format!("tachyon-cache-it-{}", Uuid::new_v4()));
    let ca_dir = std::env::temp_dir().join(format!("tachyon-cache-ca-{}", Uuid::new_v4()));

    let raw_key = [0x55_u8; 32];
    let app_key = format!("base64:{}", STANDARD.encode(raw_key));
    let secret = "test-cache-proxy-secret";

    let application = app::testing::configure()
        .with_envs([
            ("APP_KEY", app_key),
            ("DATABASE_URL", db_url),
            ("TACHYON_CACHE_TOKEN_SECRET", secret.to_owned()),
            ("TACHYON_CACHE_DIR", cache_dir.display().to_string()),
            ("TACHYON_PROXY_CA_DIR", ca_dir.display().to_string()),
            ("TACHYON_CACHE_CAPABILITY_HOST", "127.0.0.1".to_owned()),
        ])
        .create();
    application.boot().await.expect("boot app");

    let upstream = spawn_mock_upstream(&[
        "results-receiver.actions.githubusercontent.com",
        "pipelinesghubeus13.actions.githubusercontent.com",
    ])
    .await;

    let encrypter = Encrypter::new(raw_key, Cipher::Aes256Cbc).expect("encrypter");
    let proxy_ca = ProxyCaService::new();
    proxy_ca
        .initialize(&ca_dir, &encrypter, 32, Duration::from_secs(3600))
        .expect("init proxy ca");
    let proxy_ca_der = proxy_ca.current().expect("ca").ca_cert_der().clone();

    let mut upstream_roots = RootCertStore::empty();
    upstream_roots
        .add(upstream.root_ca_der.clone())
        .expect("add upstream root");
    let upstream_tls = Arc::new(build_upstream_tls_config_with_roots(upstream_roots).expect("upstream tls"));

    let mut host_map = HashMap::new();
    host_map.insert(
        "results-receiver.actions.githubusercontent.com".to_owned(),
        upstream.addr,
    );
    host_map.insert(
        "pipelinesghubeus13.actions.githubusercontent.com".to_owned(),
        upstream.addr,
    );
    let egress = EgressPolicy::strict()
        .with_allowed_ports(vec![443])
        .with_allow_non_public_ips(true)
        .with_resolver(Arc::new(MapResolver { hosts: host_map }));

    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind container listener");
    let proxy_addr = listener.local_addr().expect("proxy addr");

    let runtime = (*application.resolve::<DaemonRuntime>().await).clone();
    runtime.set_container_ingress_port(proxy_addr.port());

    let cache = (*application.resolve::<CacheService>().await).clone();
    cache.attach_app(application.clone());

    let mut hooks = ProxyHookChain::new().with_hook(Arc::new(CacheProxyHook::new(cache.clone())));
    if let Some(downstream) = extra_hook {
        hooks = hooks.with_hook(downstream);
    }

    let verifier = CacheJobTokenVerifier::from_secret_material(Some(secret.as_bytes()));
    let proxy_state = ContainerProxyState::new(
        verifier.clone(),
        proxy_ca,
        HostAllowlist::parse("results-receiver.actions.githubusercontent.com,pipelines*.actions.githubusercontent.com"),
    )
    .with_egress_policy(egress)
    .with_hooks(hooks)
    .with_upstream_tls(upstream_tls);

    let router = build_container_router_with_cache(verifier.clone(), Some(cache.clone()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_handle = tokio::spawn(serve_container_surface(
        listener,
        router,
        proxy_state,
        shutdown_tx.clone(),
        shutdown_rx,
    ));

    CacheProxyHarness {
        app: application,
        proxy_addr,
        proxy_ca_der,
        verifier,
        cache,
        upstream,
        client: reqwest::Client::new(),
        shutdown_tx,
        server_handle,
        temp_dirs: vec![cache_dir, ca_dir],
        db_path,
    }
}

async fn seed_repo_and_job(app: &laravel::Application, branch: &str) -> (i64, i64) {
    app.scope(async || {
        let repo = Repository::factory().create().await.expect("create repo");
        let job = create!(WorkflowJob::factory() {
            repository_id: repo.id,
            head_branch: Some(branch.to_owned()),
        })
        .await
        .expect("create job");
        (repo.id, job.id)
    })
    .await
}

#[tokio::test]
async fn v2_twirp_single_put_multiblock_exact_prefix_restore_and_range_downloads() {
    let harness = spawn_cache_proxy_harness(None).await;
    let (_repo_a, job_a) = seed_repo_and_job(&harness.app, "main").await;
    let (_repo_b, job_b) = seed_repo_and_job(&harness.app, "main").await;

    let token_a = harness
        .verifier
        .issue(job_a, Duration::from_secs(300))
        .expect("token a");
    let token_b = harness
        .verifier
        .issue(job_b, Duration::from_secs(300))
        .expect("token b");

    let host = "results-receiver.actions.githubusercontent.com";
    let mut client = open_bumped_http1_client(harness.proxy_addr, host, &token_a, harness.proxy_ca_der.clone()).await;

    // 1. Single PUT save via v2 Twirp
    let payload_1 = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/CreateCacheEntry",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "Linux-cargo-v1",
                "version": "ver-abc"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let create_resp: serde_json::Value = serde_json::from_slice(&body).expect("parse create");
    assert_eq!(create_resp["ok"], true);
    let upload_url = create_resp["signed_upload_url"].as_str().expect("upload url");
    assert!(upload_url.contains(&format!(":{}/v1/cache/blobs/", harness.proxy_addr.port())));

    // Upload blob via single PUT (no Authorization header — capability URL auth only!)
    let put_resp = harness
        .client
        .put(upload_url)
        .body(payload_1.to_vec())
        .send()
        .await
        .expect("single put");
    assert_eq!(put_resp.status(), StatusCode::CREATED);

    // Finalize upload
    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/FinalizeCacheEntryUpload",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "Linux-cargo-v1",
                "version": "ver-abc",
                "size_bytes": payload_1.len().to_string()
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let fin_resp: serde_json::Value = serde_json::from_slice(&body).expect("parse finalize");
    assert_eq!(fin_resp["ok"], true);
    assert!(!fin_resp["entry_id"].as_str().unwrap_or_default().is_empty());

    // 2. Multi-block Azure Block Blob save (`comp=block` + `comp=blocklist`)
    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/CreateCacheEntry",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "Linux-cargo-v2",
                "version": "ver-abc"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let create_resp_2: serde_json::Value = serde_json::from_slice(&body).expect("parse create 2");
    let upload_url_2 = create_resp_2["signed_upload_url"].as_str().expect("upload url 2");

    let block1_id = STANDARD.encode("block-0001");
    let block2_id = STANDARD.encode("block-0002");
    let part_1 = b"hello-from-block-one|";
    let part_2 = b"and-block-two-assembled!";

    let r1 = harness
        .client
        .put(format!("{upload_url_2}&comp=block&blockid={block1_id}"))
        .body(part_1.to_vec())
        .send()
        .await
        .expect("put block 1");
    assert_eq!(r1.status(), StatusCode::CREATED);

    let r2 = harness
        .client
        .put(format!("{upload_url_2}&comp=block&blockid={block2_id}"))
        .body(part_2.to_vec())
        .send()
        .await
        .expect("put block 2");
    assert_eq!(r2.status(), StatusCode::CREATED);

    let block_list_xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><BlockList><Latest>{block1_id}</Latest><Latest>{block2_id}</Latest></BlockList>"#
    );
    let r_list = harness
        .client
        .put(format!("{upload_url_2}&comp=blocklist"))
        .header(header::CONTENT_TYPE, "application/xml")
        .body(block_list_xml)
        .send()
        .await
        .expect("put blocklist");
    assert_eq!(r_list.status(), StatusCode::CREATED);

    let expected_assembled = [part_1.as_slice(), part_2.as_slice()].concat();
    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/FinalizeCacheEntryUpload",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "Linux-cargo-v2",
                "version": "ver-abc",
                "size_bytes": expected_assembled.len()
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let fin_resp_2: serde_json::Value = serde_json::from_slice(&body).expect("parse fin 2");
    assert_eq!(fin_resp_2["ok"], true);

    // 3. Exact restore + HEAD + full GET + Range (206) + Invalid Range (416)
    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/GetCacheEntryDownloadURL",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "Linux-cargo-v1",
                "restore_keys": [],
                "version": "ver-abc"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let dl_resp: serde_json::Value = serde_json::from_slice(&body).expect("dl resp");
    assert_eq!(dl_resp["ok"], true);
    assert_eq!(dl_resp["matched_key"], "Linux-cargo-v1");
    let dl_url = dl_resp["signed_download_url"].as_str().expect("dl url");

    // HEAD
    let head_resp = harness.client.head(dl_url).send().await.expect("head");
    assert_eq!(head_resp.status(), StatusCode::OK);
    assert_eq!(
        head_resp
            .headers()
            .get(header::CONTENT_LENGTH)
            .unwrap()
            .to_str()
            .unwrap(),
        payload_1.len().to_string()
    );
    assert_eq!(
        head_resp
            .headers()
            .get(header::ACCEPT_RANGES)
            .unwrap()
            .to_str()
            .unwrap(),
        "bytes"
    );

    // Full GET
    let full_get = harness.client.get(dl_url).send().await.expect("full get");
    assert_eq!(full_get.status(), StatusCode::OK);
    assert_eq!(full_get.bytes().await.expect("bytes").as_ref(), payload_1);

    // Single-range GET -> 206 Partial Content
    let range_get = harness
        .client
        .get(dl_url)
        .header(header::RANGE, "bytes=10-19")
        .send()
        .await
        .expect("range get");
    assert_eq!(range_get.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        range_get
            .headers()
            .get(header::CONTENT_RANGE)
            .unwrap()
            .to_str()
            .unwrap(),
        format!("bytes 10-19/{}", payload_1.len())
    );
    assert_eq!(
        range_get.bytes().await.expect("range bytes").as_ref(),
        &payload_1[10..=19]
    );

    // Invalid Range -> 416 Range Not Satisfiable
    let bad_range = harness
        .client
        .get(dl_url)
        .header(header::RANGE, "bytes=9999-10000")
        .send()
        .await
        .expect("bad range");
    assert_eq!(bad_range.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // 4. Prefix restore (`restore_keys`) selects newest (`Linux-cargo-v2`) and verifies assembled blocks
    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/GetCacheEntryDownloadURL",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "Linux-cargo-v3-miss",
                "restore_keys": ["Linux-cargo-"],
                "version": "ver-abc"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let prefix_resp: serde_json::Value = serde_json::from_slice(&body).expect("prefix resp");
    assert_eq!(prefix_resp["ok"], true);
    assert_eq!(prefix_resp["matched_key"], "Linux-cargo-v2");
    let dl_url_2 = prefix_resp["signed_download_url"].as_str().expect("dl url 2");
    let assembled_bytes = harness
        .client
        .get(dl_url_2)
        .send()
        .await
        .expect("get assembled")
        .bytes()
        .await
        .expect("bytes");
    assert_eq!(assembled_bytes.as_ref(), expected_assembled.as_slice());

    // 5. Cross-repository isolation: job_b (different repo) sees cache miss for repo_a's key
    let mut client_b = open_bumped_http1_client(harness.proxy_addr, host, &token_b, harness.proxy_ca_der.clone()).await;
    let (status, _, body) = send_bumped_request(
        &mut client_b,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/GetCacheEntryDownloadURL",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "Linux-cargo-v1",
                "restore_keys": ["Linux-cargo-"],
                "version": "ver-abc"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let miss_b: serde_json::Value = serde_json::from_slice(&body).expect("miss b");
    assert_eq!(miss_b["ok"], false);

    // Zero cache requests ever leaked to upstream!
    assert_eq!(harness.upstream.hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn v1_rest_chunked_patch_save_commit_restore_and_cross_protocol_sharing() {
    let harness = spawn_cache_proxy_harness(None).await;
    let (_repo_id, job_id) = seed_repo_and_job(&harness.app, "feature/cache").await;
    let token = harness.verifier.issue(job_id, Duration::from_secs(300)).expect("token");

    let v1_host = "pipelinesghubeus13.actions.githubusercontent.com";
    let mut v1_client =
        open_bumped_http1_client(harness.proxy_addr, v1_host, &token, harness.proxy_ca_der.clone()).await;

    // 1. Reserve via v1 POST /_apis/artifactcache/caches
    let (status, _, body) = send_bumped_request(
        &mut v1_client,
        v1_host,
        Method::POST,
        "/_apis/artifactcache/caches?api-version=6.0-preview.1",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "v1-deps-alpha",
                "version": "sha-v1"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let reserve: serde_json::Value = serde_json::from_slice(&body).expect("reserve json");
    let cache_id = reserve["cacheId"].as_i64().expect("cacheId");

    // 2. Upload two chunks via PATCH with Content-Range
    let chunk_a = b"AAAAAAAAAA"; // 10 bytes: 0..=9
    let chunk_b = b"BBBBBBBBBB"; // 10 bytes: 10..=19
    let (status, _, _) = send_bumped_request(
        &mut v1_client,
        v1_host,
        Method::PATCH,
        &format!("/_apis/artifactcache/caches/{cache_id}?api-version=6.0-preview.1"),
        vec![
            ("content-range", "bytes 0-9/*"),
            ("content-type", "application/octet-stream"),
        ],
        Bytes::from_static(chunk_a),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _, _) = send_bumped_request(
        &mut v1_client,
        v1_host,
        Method::PATCH,
        &format!("/_apis/artifactcache/caches/{cache_id}?api-version=6.0-preview.1"),
        vec![
            ("content-range", "bytes 10-19/*"),
            ("content-type", "application/octet-stream"),
        ],
        Bytes::from_static(chunk_b),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 3. Commit via POST /_apis/artifactcache/caches/:id
    let (status, _, _) = send_bumped_request(
        &mut v1_client,
        v1_host,
        Method::POST,
        &format!("/_apis/artifactcache/caches/{cache_id}?api-version=6.0-preview.1"),
        vec![("content-type", "application/json")],
        Bytes::from(serde_json::to_vec(&serde_json::json!({ "size": 20 })).expect("json")),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 4. Exact and prefix restore via v1 GET /_apis/artifactcache/cache
    let (status, _, body) = send_bumped_request(
        &mut v1_client,
        v1_host,
        Method::GET,
        "/_apis/artifactcache/cache?keys=v1-deps-miss,v1-deps-&version=sha-v1",
        vec![],
        Bytes::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let lookup: serde_json::Value = serde_json::from_slice(&body).expect("lookup json");
    assert_eq!(lookup["cacheKey"], "v1-deps-alpha");
    assert_eq!(lookup["scope"], "refs/heads/feature/cache");
    let archive_url = lookup["archiveLocation"].as_str().expect("archiveLocation");

    let downloaded = harness
        .client
        .get(archive_url)
        .send()
        .await
        .expect("download v1 archive")
        .bytes()
        .await
        .expect("bytes");
    assert_eq!(downloaded.as_ref(), b"AAAAAAAAAABBBBBBBBBB");

    // 5. Miss returns 204 No Content
    let (status, _, _) = send_bumped_request(
        &mut v1_client,
        v1_host,
        Method::GET,
        "/_apis/artifactcache/cache?keys=nonexistent&version=sha-v1",
        vec![],
        Bytes::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 6. Cross-protocol sharing: v2 Twirp restores the exact same entry saved via v1!
    let v2_host = "results-receiver.actions.githubusercontent.com";
    let mut v2_client =
        open_bumped_http1_client(harness.proxy_addr, v2_host, &token, harness.proxy_ca_der.clone()).await;
    let (status, _, body) = send_bumped_request(
        &mut v2_client,
        v2_host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/GetCacheEntryDownloadURL",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "v1-deps-alpha",
                "restore_keys": [],
                "version": "sha-v1"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v2_hit: serde_json::Value = serde_json::from_slice(&body).expect("v2 hit");
    assert_eq!(v2_hit["ok"], true);
    assert_eq!(v2_hit["matched_key"], "v1-deps-alpha");

    assert_eq!(harness.upstream.hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn collision_capability_security_and_non_cache_passthrough_for_t11() {
    let (tap_tx, mut tap_rx) = mpsc::channel(16);
    let wiretap = WiretapHandle::new(tap_tx).with_directions(true, false);
    let downstream_hook = Arc::new(DownstreamArtifactTapHook { wiretap });
    let harness = spawn_cache_proxy_harness(Some(downstream_hook)).await;

    let (_repo_id, job_id) = seed_repo_and_job(&harness.app, "main").await;
    let token = harness.verifier.issue(job_id, Duration::from_secs(300)).expect("token");
    let host = "results-receiver.actions.githubusercontent.com";

    let mut client = open_bumped_http1_client(harness.proxy_addr, host, &token, harness.proxy_ca_der.clone()).await;

    // 1. Collision handling: first v2 CreateCacheEntry succeeds, duplicate v2 returns ok: false,
    //    and duplicate v1 returns 409 Conflict.
    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/CreateCacheEntry",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "dup-key",
                "version": "dup-ver"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let first: serde_json::Value = serde_json::from_slice(&body).expect("first");
    assert_eq!(first["ok"], true);
    let write_url = first["signed_upload_url"].as_str().expect("write url").to_owned();

    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.CacheService/CreateCacheEntry",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "dup-key",
                "version": "dup-ver"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let dup_v2: serde_json::Value = serde_json::from_slice(&body).expect("dup v2");
    assert_eq!(dup_v2["ok"], false);

    let (status, _, _) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/_apis/artifactcache/caches",
        vec![("content-type", "application/json")],
        Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "key": "dup-key",
                "version": "dup-ver"
            }))
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 2. Capability URL tampering, wrong scope, and expiry rejection
    // Tampered signature -> 401
    let tampered_url = format!("{write_url}tampered");
    let resp = harness
        .client
        .put(&tampered_url)
        .body("x")
        .send()
        .await
        .expect("tampered");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Wrong scope (GET on a write-scoped URL) -> 403 Forbidden
    let resp = harness.client.get(&write_url).send().await.expect("wrong scope");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Expired capability URL -> 401
    let expired_url = harness
        .cache
        .signer()
        .mint_url_at(
            "127.0.0.1",
            harness.proxy_addr.port(),
            1,
            BlobCapabilityScope::Write,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            Duration::from_secs(60),
        )
        .expect("mint expired");
    let resp = harness
        .client
        .put(&expired_url)
        .body("x")
        .send()
        .await
        .expect("expired");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // /v1/cache/health remains protected by CacheJobToken bearer auth
    let unauth_health = harness
        .client
        .get(format!("http://{}/v1/cache/health", harness.proxy_addr))
        .send()
        .await
        .expect("unauth health");
    assert_eq!(unauth_health.status(), StatusCode::UNAUTHORIZED);

    let auth_health = harness
        .client
        .get(format!("http://{}/v1/cache/health", harness.proxy_addr))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .expect("auth health");
    assert_eq!(auth_health.status(), StatusCode::OK);

    // 3. Non-cache path (ArtifactService) passes through to upstream AND hits downstream T-11 tap hook!
    let (status, _, body) = send_bumped_request(
        &mut client,
        host,
        Method::POST,
        "/twirp/github.actions.results.api.v1.ArtifactService/CreateArtifact",
        vec![("content-type", "application/json")],
        Bytes::from_static(br#"{"name":"build-artifact"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let upstream_resp: serde_json::Value = serde_json::from_slice(&body).expect("upstream json");
    assert_eq!(upstream_resp["upstream"], true);
    assert_eq!(
        upstream_resp["path"],
        "/twirp/github.actions.results.api.v1.ArtifactService/CreateArtifact"
    );
    assert_eq!(harness.upstream.hits.load(Ordering::SeqCst), 1);

    let tapped = tap_rx.recv().await.expect("downstream T-11 tap event");
    assert_eq!(tapped.direction, WiretapDirection::Request);
    assert_eq!(
        tapped.chunk(),
        Some(&Bytes::from_static(br#"{"name":"build-artifact"}"#))
    );
}

#[tokio::test]
async fn lru_eviction_pending_ttl_orphan_sweep_and_control_plane_cache_api() {
    let (db_url, db_path) = common::unique_sqlite_url("cache-evictor");
    let server = common::spawn_app_with(TestAppOptions {
        database_url: Some(db_url),
        // High-water mark: 200 bytes; 85% low-water target = 170 bytes.
        cache_max_bytes: Some(200),
        ..TestAppOptions::default()
    })
    .await;

    let cache = (*server.app.resolve::<CacheService>().await).clone();
    let (repo_id, job_id) = seed_repo_and_job(&server.app, "main").await;
    let scope = cache.resolve_job_scope(job_id).await.expect("scope");

    // Helper to create & commit a 100-byte entry via CacheService + storage
    let commit_100b = |key: &'static str| {
        let cache = cache.clone();
        let client = server.client.clone();
        async move {
            let outcome = cache.reserve_entry(repo_id, key, "v1").await.expect("reserve");
            let app::services::cache::ReserveOutcome::Reserved {
                entry_id,
                signed_upload_url,
                storage_path,
            } = outcome
            else {
                panic!("expected reservation for {key}");
            };
            let put = client
                .put(&signed_upload_url)
                .body(vec![b'x'; 100])
                .send()
                .await
                .expect("put 100b");
            assert_eq!(put.status(), StatusCode::CREATED);
            cache
                .finalize_by_key(repo_id, key, "v1", Some(100))
                .await
                .expect("finalize");
            (entry_id, storage_path)
        }
    };

    // Create 3 committed entries of 100 bytes each (total 300 > 200 max_bytes).
    let (id_1, path_1) = commit_100b("entry-1").await;
    let (id_2, path_2) = commit_100b("entry-2").await;
    let (id_3, path_3) = commit_100b("entry-3").await;

    // Backdate last_accessed_at so LRU order is deterministic: entry-2 (oldest) < entry-1 < entry-3 (newest).
    let t_old = Timestamp::from_second(1_700_000_100).expect("ts");
    let t_mid = Timestamp::from_second(1_700_000_200).expect("ts");
    let t_new = Timestamp::from_second(1_700_000_300).expect("ts");
    server
        .app
        .scope(async || {
            for (id, ts) in [(id_2, t_old), (id_1, t_mid), (id_3, t_new)] {
                let mut row = CacheEntry::find_or_fail(id).await.expect("find");
                update!(row {
                    last_accessed_at: Some(ts)
                })
                .await
                .expect("update ts");
            }
        })
        .await;

    // Perform a lookup on entry-1 to verify hit_count increments and is reported by GET /api/v1/cache.
    let hit = cache
        .lookup_entry(&scope, "entry-1", &[], "v1")
        .await
        .expect("lookup")
        .expect("hit");
    assert_eq!(hit.entry_id, id_1);
    // Reset entry-1 last_accessed_at back to t_mid? No: entry-1 was JUST accessed, so now
    // LRU order is: entry-2 (t_old) < entry-3 (t_new) < entry-1 (now)!
    // Evicting down to <= 170 bytes from 300 bytes must evict entry-2 AND entry-3 (leaving 100 <= 170), keeping entry-1!

    // Also create a stale pending entry (> 2h old) with a staging dir
    let pending_outcome = cache
        .reserve_entry(repo_id, "stale-pending", "v1")
        .await
        .expect("pending");
    let app::services::cache::ReserveOutcome::Reserved {
        entry_id: pending_id,
        storage_path: pending_path,
        signed_upload_url: pending_url,
    } = pending_outcome
    else {
        panic!("expected pending");
    };
    let _ = server.client.put(&pending_url).body(b"partial".to_vec()).send().await;
    let old_created = Timestamp::from_second(1_700_000_000).expect("old ts");
    server
        .app
        .scope(async || {
            db::query!("UPDATE cache_entries SET created_at = {old_created} WHERE id = {pending_id}")
                .update()
                .await
                .expect("backdate pending");
        })
        .await;

    // Also create a committed entry whose backing file on disk is missing
    let (missing_id, missing_path) = commit_100b("missing-blob").await;
    cache.storage().remove_blob(&missing_path).await.expect("delete blob");

    // Also drop an orphan blob file and an orphan staging directory on disk
    let orphan_blob = cache.storage().blobs_dir().join("orphan-unreferenced.blob");
    let orphan_stage = cache.storage().staging_dir().join("orphan-stage-dir");
    tokio::fs::write(&orphan_blob, b"junk")
        .await
        .expect("write orphan blob");
    tokio::fs::create_dir_all(&orphan_stage)
        .await
        .expect("mkdir orphan stage");

    // Check Control Plane GET /api/v1/cache before prune
    let stats_before: CacheStatsResponse = server
        .client
        .get(server.control_url("/api/v1/cache"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("get stats")
        .json()
        .await
        .expect("parse stats");
    assert_eq!(stats_before.max_bytes, 200);
    assert_eq!(stats_before.target_bytes, 170);
    assert_eq!(stats_before.committed_entries, 4); // 3 + missing-blob
    assert_eq!(stats_before.pending_entries, 1);
    assert_eq!(stats_before.total_hits, 1);

    // Trigger manual prune via Control Plane POST /api/v1/cache/prune
    let prune_resp: CachePruneResponse = server
        .client
        .post(server.control_url("/api/v1/cache/prune"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .json(&CachePruneRequest::default())
        .send()
        .await
        .expect("post prune")
        .json()
        .await
        .expect("parse prune");

    assert_eq!(prune_resp.expired_pending_entries, 1);
    assert_eq!(prune_resp.missing_file_entries_cleaned, 1);
    assert_eq!(prune_resp.evicted_entries, 2);
    assert_eq!(prune_resp.evicted_bytes, 200);
    assert_eq!(prune_resp.orphan_files_removed, 1);
    assert_eq!(prune_resp.orphan_dirs_removed, 1);
    assert_eq!(prune_resp.remaining_committed_entries, 1);
    assert_eq!(prune_resp.remaining_committed_bytes, 100);

    // Verify disk & DB state: entry-1 survived, entry-2 & entry-3 evicted & unlinked, orphans gone.
    assert!(cache.storage().blob_exists(&path_1).await);
    assert!(!cache.storage().blob_exists(&path_2).await);
    assert!(!cache.storage().blob_exists(&path_3).await);
    assert!(!cache.storage().resolve_staging_dir(&pending_path).unwrap().exists());
    assert!(!orphan_blob.exists());
    assert!(!orphan_stage.exists());

    server
        .app
        .scope(async || {
            assert_eq!(
                CacheEntry::find_or_fail(id_1).await.unwrap().status,
                CacheEntryStatus::Committed
            );
            assert_eq!(
                CacheEntry::find_or_fail(id_2).await.unwrap().status,
                CacheEntryStatus::Evicted
            );
            assert_eq!(
                CacheEntry::find_or_fail(id_3).await.unwrap().status,
                CacheEntryStatus::Evicted
            );
            assert_eq!(
                CacheEntry::find_or_fail(pending_id).await.unwrap().status,
                CacheEntryStatus::Evicted
            );
            assert_eq!(
                CacheEntry::find_or_fail(missing_id).await.unwrap().status,
                CacheEntryStatus::Evicted
            );
        })
        .await;

    // Verify GET /api/v1/cache after prune reflects remaining state
    let stats_after: CacheStatsResponse = server
        .client
        .get(server.control_url("/api/v1/cache"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("get stats after")
        .json()
        .await
        .expect("parse stats after");
    assert_eq!(stats_after.committed_entries, 1);
    assert_eq!(stats_after.total_bytes, 100);
    assert_eq!(stats_after.pending_entries, 0);
    assert_eq!(stats_after.evicted_entries, 4);

    let _ = server.shutdown().await;
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("sqlite-shm"));
}
