use super::*;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Json, Router};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::sync::mpsc;

type Request = (String, BTreeMap<String, String>, Option<String>);

async fn handler(
    State(tx): State<mpsc::UnboundedSender<Request>>,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    let token = headers
        .get("authorization")
        .map(|v| v.to_str().unwrap().to_owned());
    tx.send((uri.path().to_owned(), query.clone(), token))
        .unwrap();
    let item = json!({"name":"@corp/ui","latestVersion":"1.2.3","description":"components","unexpected":"discard"});
    match query.get("name").map(String::as_str) {
        None => Json(json!({"code":200,"body":{"total":3,"rows":[item]}})).into_response(),
        Some("wait") => std::future::pending().await,
        Some("denied") => (StatusCode::UNAUTHORIZED, "mock-read").into_response(),
        Some("redirect") => Redirect::temporary("/outside").into_response(),
        Some("echo") => {
            Json(json!({"data":[{"name":"ui","version":"1.0.0","description":"mock-read"}]}))
                .into_response()
        }
        Some("empty") => Json(json!({"data":{"total":1,"data":[]}})).into_response(),
        _ => Json(json!({"data":{"pages":2,"data":[item]}})).into_response(),
    }
}

async fn fixture() -> (Config, Url, mpsc::UnboundedReceiver<Request>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(handler).with_state(tx))
            .await
            .unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::with_user_rc(dir.path().join("empty"));
    cfg.load(dir.path(), None).unwrap();
    cfg.set_cli("no_proxy", "127.0.0.1");
    cfg.set_cli("registry", root.as_str());
    cfg.set_cli("@corp:registry", root.join("private/").unwrap().as_str());
    cfg.set_cli(
        &super::super::auth::read_token_key(root.as_str()),
        "mock-read",
    );
    cfg.set_cli(
        &super::super::auth::write_token_key(root.join("private/").unwrap().as_str()),
        "mock-write",
    );
    (cfg, root, rx)
}

#[tokio::test]
async fn public_index_routes_and_decodes_official_pages() {
    let (cfg, local, mut rx) = fixture().await;
    let search = RegistrySearch::from_config(&cfg).unwrap();
    let mut endpoint = Endpoint::new(DEFAULT_REGISTRY).unwrap();
    assert_eq!(endpoint.url.as_str(), PUBLIC_INDEX);
    endpoint.url = local.join(endpoint.url.path()).unwrap();
    let result = search.request(endpoint, "a & b", 1, 2).await.unwrap();
    let (path, params, auth) = rx.recv().await.unwrap();
    assert_eq!(path, "/ohpmweb/registry/oh-package/openapi/v1/search");
    assert_eq!(params["condition"], "a & b");
    assert_eq!(params["pageNum"], "1");
    assert_eq!(params["pageSize"], "2");
    assert_eq!(auth, None);
    assert!(result.has_next);
    assert_eq!(result.total, Some(3));
    assert_eq!(result.packages[0].version, "1.2.3");
}

#[tokio::test]
async fn scope_precedence_pagination_and_module_identity() {
    let (cfg, root, mut rx) = fixture().await;
    let search = RegistrySearch::from_config(&cfg).unwrap();
    let first = search.search("ui + kit", 1, 10).await.unwrap();
    let (path, params, auth) = rx.recv().await.unwrap();
    assert_eq!(path, "/api/packages/search");
    assert_eq!(params["currentPage"], "1");
    assert_eq!(params["name"], "ui + kit");
    assert_eq!(auth.as_deref(), Some("mock-read"));
    assert!(first.has_next);
    assert_eq!(first.session_id, search.id());
    assert_ne!(
        first.session_id,
        RegistrySearch::from_config(&cfg).unwrap().id()
    );
    for query in ["@corp", "@corp/ui"] {
        let page = search.search(query, 2, 10).await.unwrap();
        let (path, params, auth) = rx.recv().await.unwrap();
        assert_eq!(path, "/private/api/packages/search");
        assert_eq!(params["currentPage"], "2");
        assert_eq!(auth, None);
        assert_eq!(page.source, root.join(&path).unwrap());
        assert_eq!(page.packages[0].description.as_deref(), Some("components"));
        assert!(!page.has_next);
        assert!(!format!("{page:?}").contains("mock-"));
    }
    let empty = search.search("empty", 3, 10).await.unwrap();
    assert!(!empty.has_next && empty.packages.is_empty());
    assert!(search.search("x", 0, 1).await.is_err());
    assert!(search.search("x", 1, 0).await.is_err());
}

#[tokio::test]
async fn rejects_credential_echoes_and_redirects_and_cancels_in_flight() {
    let (mut cfg, _, mut rx) = fixture().await;
    let search = RegistrySearch::from_config(&cfg).unwrap();
    for (q, code) in [
        ("denied", "SearchAuthError"),
        ("echo", "InvalidSearchResponse"),
        ("redirect", "SearchRequestFailed"),
    ] {
        let err = search.search(q, 1, 5).await.unwrap_err();
        assert_eq!(err.code, code);
        assert!(!format!("{err:?}").contains("mock-"));
        assert_eq!(rx.recv().await.unwrap().0, "/api/packages/search");
    }
    let other = search.clone();
    let task = tokio::spawn(async move { other.search("wait", 1, 5).await });
    assert_eq!(rx.recv().await.unwrap().1["name"], "wait");
    search.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().code, "SearchCancelled");
    assert_eq!(
        search.search("next", 1, 5).await.unwrap_err().code,
        "SearchCancelled"
    );
    assert!(rx.try_recv().is_err());
    cfg.set_cli("registry", "https://user:mock-secret@example.invalid/");
    let err = RegistrySearch::from_config(&cfg)
        .unwrap()
        .search("q", 1, 1)
        .await
        .unwrap_err();
    assert_eq!(err.code, "InvalidSearchRegistry");
    assert!(!format!("{err:?}").contains("mock-secret"));
}
