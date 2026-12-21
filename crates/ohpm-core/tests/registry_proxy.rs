//! Keep proxy environment changes isolated in this single-test process.
use std::time::Duration;

use ohpm_core::{config::Config, registry::RegistryClient};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

async fn endpoint(name: &'static str, tx: mpsc::Sender<(&'static str, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0; 8];
            stream.read_exact(&mut buf).await.unwrap();
            tx.send((name, buf)).await.unwrap();
            // No TLS server is needed. The first bytes distinguish a CONNECT
            // request at the proxy from a ClientHello at the origin.
            let _ = stream
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        }
    });
    address.to_string()
}

#[test]
fn registry_proxy_routes() {
    for key in ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "ALL_PROXY"] {
        std::env::remove_var(key);
        std::env::remove_var(key.to_lowercase());
        std::env::remove_var(format!("OHPM_{key}"));
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (tx, mut rx) = mpsc::channel(8);
            let http = format!("http://{}", endpoint("http", tx.clone()).await);
            let https = format!("http://{}", endpoint("https", tx.clone()).await);
            let origin = endpoint("direct", tx).await;
            let dir = tempfile::tempdir().unwrap();
            for (mode, via_http, via_https) in [
                ("both", "http", "https"),
                ("http", "http", "http"),
                ("https", "https", "https"),
                ("env", "http", "https"),
            ] {
                let mut config = Config::with_user_rc(dir.path().join("empty"));
                config.load(dir.path(), None).unwrap();
                if mode == "env" {
                    std::env::set_var("http_proxy", &http);
                    std::env::set_var("HTTPS_PROXY", &https);
                    std::env::set_var("no_proxy", "127.0.0.1");
                } else {
                    if mode != "https" {
                        config.set_cli("http_proxy", &http);
                    }
                    if mode != "http" {
                        config.set_cli("https_proxy", &https);
                    }
                    config.set_cli("no_proxy", "127.0.0.1");
                }
                let mut invalid = config.clone();
                invalid.set_cli("http_proxy", "http://[");
                assert!(RegistryClient::from_config(&invalid).is_err());
                let client = RegistryClient::from_config(&config).unwrap();
                for (scheme, target, expected, prefix) in [
                    ("http", "registry.invalid", via_http, &b"GET http"[..]),
                    ("https", "registry.invalid", via_https, b"CONNECT "),
                    ("http", origin.as_str(), "direct", b"GET /"),
                    ("https", origin.as_str(), "direct", b"\x16\x03"),
                ] {
                    let url = format!("{scheme}://{target}/");
                    let _ = client
                        .http()
                        .get(&url)
                        .timeout(Duration::from_secs(3))
                        .send()
                        .await;
                    let (actual, bytes) = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(actual, expected, "{mode} {url}");
                    assert!(bytes.starts_with(prefix), "{mode} {url} {bytes:?}");
                }
            }
        });
}
