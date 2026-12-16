use reqwest::RequestBuilder;
use rumbo_serve::Failure;
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

use super::OAuth;

#[derive(Deserialize)]
struct Protection {
    authorization_servers: Vec<Url>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct Endpoints {
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    pub registration_endpoint: Option<Url>,
    #[serde(default)]
    code_challenge_methods_supported: Vec<String>,
    #[serde(skip)]
    pub scopes: Vec<String>,
}

pub fn safe(url: &Url) -> Result<(), Failure> {
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || local && url.scheme() == "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Failure::new(
            "MCP authentication needs HTTPS or a loopback HTTP address without credentials or fragments",
        ));
    }
    Ok(())
}

impl OAuth {
    pub(super) fn address(&self) -> Result<Url, Failure> {
        Url::parse(&self.server).map_err(|_| Failure::new("invalid MCP server url"))
    }

    pub(super) async fn metadata<T: DeserializeOwned>(&self, request: RequestBuilder) -> Option<T> {
        let mut response = request
            .header("accept", "application/json")
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if data.len() + chunk.len() > 1 << 20 {
                return None;
            }
            data.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&data).ok()
    }

    async fn get<T: DeserializeOwned>(&self, address: &str) -> Option<T> {
        let url = Url::parse(address).ok()?;
        safe(&url).ok()?;
        self.metadata(self.client.get(url)).await
    }

    pub(super) async fn discover(&self) -> Result<Endpoints, Failure> {
        let server = self.address()?;
        safe(&server)?;
        let root = server.origin().ascii_serialization();
        let resource = format!("{root}/.well-known/oauth-protected-resource");
        let mut candidates = Vec::new();
        if let Some(hint) = self.hint.get().filter(|s| !s.is_empty()) {
            candidates.push(hint.clone());
        }
        candidates.push(format!(
            "{}{}",
            resource,
            server.path().trim_end_matches('/')
        ));
        candidates.push(resource);
        candidates.dedup();

        let mut issuer = root;
        let mut scopes = vec![];
        for candidate in candidates {
            if let Some(protection) = self.get::<Protection>(&candidate).await
                && let Some(url) = protection.authorization_servers.first()
            {
                safe(url)?;
                issuer = url.as_str().trim_end_matches('/').to_string();
                scopes = protection.scopes_supported;
                break;
            }
        }

        let url = Url::parse(&issuer).map_err(|_| Failure::new("invalid OAuth issuer"))?;
        let root = url.origin().ascii_serialization();
        let path = url.path().trim_end_matches('/');
        let mut candidates = vec![
            format!("{root}/.well-known/oauth-authorization-server{path}"),
            format!("{root}/.well-known/openid-configuration{path}"),
            format!("{issuer}/.well-known/openid-configuration"),
        ];
        candidates.dedup();
        for candidate in candidates {
            if let Some(mut found) = self.get::<Endpoints>(&candidate).await {
                safe(&found.authorization_endpoint)?;
                safe(&found.token_endpoint)?;
                if let Some(url) = &found.registration_endpoint {
                    safe(url)?;
                }
                let methods = &found.code_challenge_methods_supported;
                if !methods.is_empty() && !methods.iter().any(|m| m == "S256") {
                    return Err(Failure::new(
                        "the authorization server does not support PKCE with S256",
                    ));
                }
                found.scopes = scopes;
                return Ok(found);
            }
        }
        Err(Failure::new(
            "the server publishes no OAuth metadata; if it takes your own token, set token_env",
        ))
    }
}
