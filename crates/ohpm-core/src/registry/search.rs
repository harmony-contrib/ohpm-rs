//! One cancellable index session per selected module.

use reqwest::header::{HeaderValue, AUTHORIZATION};
use serde::Deserialize;
use tokio::sync::watch;
use url::Url;
use uuid::Uuid;

use crate::config::Config;
use crate::constants::DEFAULT_REGISTRY;
use crate::install::packument::registry_list;
use crate::{OhpmError, Result};

const PUBLIC_INDEX: &str =
    "https://ohpm.openharmony.cn/ohpmweb/registry/oh-package/openapi/v1/search";

/// A snapshot of the selected module's network and registry settings.
#[derive(Clone)]
pub struct RegistrySearch {
    id: Uuid,
    config: Config,
    client: reqwest::Client,
    cancelled: watch::Sender<bool>,
}

/// A package in a registry index. The registry's other fields are discarded.
#[derive(Debug, Deserialize)]
#[non_exhaustive]
pub struct SearchPackage {
    pub name: String,
    #[serde(rename = "latestVersion", alias = "version")]
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// One page from one endpoint, identified independently of the active module.
#[derive(Debug)]
#[non_exhaustive]
pub struct SearchPage {
    pub session_id: Uuid,
    /// Query-free search endpoint that returned this page.
    pub source: Url,
    pub page: u32,
    pub page_size: u32,
    pub total: Option<u64>,
    /// A full page is a hint when the server supplies no count.
    pub has_next: bool,
    pub packages: Vec<SearchPackage>,
}

impl RegistrySearch {
    /// Create a fresh session when the selected module or configuration changes.
    pub fn from_config(config: &Config) -> Result<Self> {
        // A redirect could leave the path covered by the registry credential.
        let client = super::proxy::client_builder(config)?
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| OhpmError::new("ClientBuildError", "Cannot build index client"))?;
        Ok(Self {
            id: Uuid::new_v4(),
            config: config.clone(),
            client,
            cancelled: watch::channel(false).0,
        })
    }

    /// Compare with SearchPage::session_id before displaying a late response.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Cancel all in-flight and future requests on this session and its clones.
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    /// Search by keyword, @scope or @scope/name. Pages start at one.
    /// Dropping the returned future also cancels just that request.
    pub async fn search(&self, keyword: &str, page: u32, page_size: u32) -> Result<SearchPage> {
        if page == 0 || page_size == 0 {
            return Err(OhpmError::new(
                "InvalidSearchPage",
                "Page and page size must be positive",
            ));
        }
        let keyword = keyword.trim();
        let registry = registry_list(&self.config, keyword)
            .into_iter()
            .next()
            .ok_or_else(invalid_source)?;
        let endpoint = Endpoint::new(&registry)?;
        self.request(endpoint, keyword, page, page_size).await
    }

    async fn request(
        &self,
        endpoint: Endpoint,
        keyword: &str,
        page: u32,
        size: u32,
    ) -> Result<SearchPage> {
        let mut cancelled = self.cancelled.subscribe();
        tokio::select! {
            biased;
            _ = cancelled.wait_for(|flag| *flag) => Err(OhpmError::new("SearchCancelled", "Registry search cancelled")),
            page = self.fetch(endpoint, keyword, page, size) => page,
        }
    }

    async fn fetch(
        &self,
        endpoint: Endpoint,
        keyword: &str,
        page: u32,
        size: u32,
    ) -> Result<SearchPage> {
        let mut request = self.client.get(endpoint.query(keyword, page, size));
        // Never forward the global environment token, a publish token or the
        // public /ohpm/ registry's token to the separate /ohpmweb/ endpoint.
        let token = if endpoint.public {
            request = request
                .header("Origin", "https://ohpm.openharmony.cn")
                .header("Referer", "https://ohpm.openharmony.cn/");
            String::new()
        } else {
            self.config.access_token(endpoint.registry.as_str(), false)
        };
        if !token.is_empty() {
            let mut header = HeaderValue::from_str(&token).map_err(|_| {
                OhpmError::new("SearchAuthError", "Invalid registry read credential")
            })?;
            header.set_sensitive(true);
            request = request.header(AUTHORIZATION, header);
        }
        let response = request
            .send()
            .await
            .map_err(|_| OhpmError::new("SearchRequestFailed", "Registry search request failed"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(http_error(status.as_u16()));
        }
        let body: serde_json::Value = response.json().await.map_err(|_| invalid_page())?;
        if let Some(code) = body.get("code").and_then(|v| v.as_u64()) {
            if code != 0 && code != 200 {
                return Err(http_error(u16::try_from(code).unwrap_or_default()));
            }
        }
        let data = body
            .get("body")
            .or_else(|| body.get("data").filter(|v| v.is_object()))
            .unwrap_or(&body);
        let rows = data
            .get("rows")
            .or_else(|| data.get("data"))
            .ok_or_else(invalid_page)?;
        let packages: Vec<SearchPackage> = Vec::deserialize(rows).map_err(|_| invalid_page())?;
        let credential = token.split_whitespace().last().unwrap_or_default();
        for item in &packages {
            if item.name.is_empty()
                || item.version.is_empty()
                || (!credential.is_empty()
                    && [&item.name, &item.version]
                        .into_iter()
                        .chain(&item.description)
                        .any(|field| field.contains(credential)))
            {
                return Err(invalid_page());
            }
        }
        let count = |field| {
            data.get(field)
                .map(|v| v.as_u64().ok_or_else(invalid_page))
                .transpose()
        };
        let total = count("total")?;
        let pages = count("pages")?;
        let has_next = !packages.is_empty()
            && match (pages, total) {
                (Some(pages), _) => u64::from(page) < pages,
                (_, Some(total)) => u64::from(page) * u64::from(size) < total,
                _ => packages.len() >= size as usize,
            };
        Ok(SearchPage {
            session_id: self.id,
            source: endpoint.url,
            page,
            page_size: size,
            total,
            has_next,
            packages,
        })
    }
}

fn invalid_source() -> OhpmError {
    OhpmError::new(
        "InvalidSearchRegistry",
        "Expected a registry URL without credentials, query or fragment",
    )
}

fn invalid_page() -> OhpmError {
    OhpmError::new("InvalidSearchResponse", "Invalid registry search response")
}

fn http_error(status: u16) -> OhpmError {
    let code = match status {
        401 | 403 => "SearchAuthError",
        _ => "SearchRequestFailed",
    };
    OhpmError::new(code, format!("Registry search failed with status {status}"))
}

struct Endpoint {
    public: bool,
    registry: Url,
    url: Url,
}

impl Endpoint {
    fn new(registry: &str) -> Result<Self> {
        let registry = Url::parse(registry).map_err(|_| invalid_source())?;
        if !matches!(registry.scheme(), "https" | "http")
            || registry.host().is_none()
            || !registry.username().is_empty()
            || registry.password().is_some()
            || registry.query().is_some()
            || registry.fragment().is_some()
        {
            return Err(invalid_source());
        }
        let public = registry.as_str() == DEFAULT_REGISTRY;
        let url = if public {
            Url::parse(PUBLIC_INDEX)
        } else {
            registry.join("api/packages/search")
        }
        .map_err(|_| invalid_source())?;
        Ok(Self {
            public,
            registry,
            url,
        })
    }

    fn query(&self, keyword: &str, page: u32, size: u32) -> Url {
        let mut url = self.url.clone();
        let mut pairs = url.query_pairs_mut();
        if self.public {
            pairs
                .append_pair("condition", keyword)
                .append_pair("pageNum", &page.to_string())
                .append_pair("sortedType", "relevancy")
                .append_pair("isHomePage", "false");
        } else {
            pairs
                .append_pair("name", keyword)
                .append_pair("currentPage", &page.to_string());
        }
        pairs.append_pair("pageSize", &size.to_string());
        drop(pairs);
        url
    }
}

#[cfg(test)]
mod tests;
