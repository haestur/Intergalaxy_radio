//! Shared HTTP and credential helpers for streaming provider adapters.

use std::time::Duration;

use reqwest::header::RETRY_AFTER;
use reqwest::{Client, Response, StatusCode};
use serde::de::DeserializeOwned;
use url::Url;

use crate::crypto::{load_credentials, SecretStore, StoredCredentials};
use crate::error::ProviderError;
use crate::models::ProviderId;

/// Builds a standard `reqwest::Client` configured for `rustls` TLS with bounded timeouts.
pub(crate) fn build_http_client() -> Result<Client, ProviderError> {
    Client::builder()
        .user_agent("IntergalacticRadio/0.1")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(ProviderError::Network)
}

/// Joins a base API URL with a relative endpoint path safely.
pub(crate) fn join_url(
    provider: ProviderId,
    base_url: &str,
    path: &str,
) -> Result<Url, ProviderError> {
    let normalized = if base_url.ends_with('/') {
        base_url.to_owned()
    } else {
        format!("{base_url}/")
    };
    let base = Url::parse(&normalized).map_err(|err| ProviderError::InvalidResponse {
        provider,
        details: format!("invalid base URL: {err}"),
    })?;
    let trimmed = path.trim_start_matches('/');
    base.join(trimmed)
        .map_err(|err| ProviderError::InvalidResponse {
            provider,
            details: format!("invalid endpoint path `{path}`: {err}"),
        })
}

/// Loads stored credentials or returns [`ProviderError::AuthExpired`].
pub(crate) async fn require_credentials(
    secrets: &dyn SecretStore,
    provider: ProviderId,
) -> Result<StoredCredentials, ProviderError> {
    load_credentials(secrets, provider)
        .await
        .map_err(|err| ProviderError::InvalidResponse {
            provider,
            details: format!("failed to access secret store: {err}"),
        })?
        .ok_or(ProviderError::AuthExpired { provider })
}

/// Extracts an access token from [`StoredCredentials`] or returns [`ProviderError::AuthExpired`].
pub(crate) fn require_access_token(
    provider: ProviderId,
    creds: &StoredCredentials,
) -> Result<&str, ProviderError> {
    creds
        .access_token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .ok_or(ProviderError::AuthExpired { provider })
}

/// Parses `Retry-After` seconds header if present as an integer.
pub(crate) fn parse_retry_after(response: &Response) -> Option<u64> {
    response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

/// Validates an HTTP response status, mapping auth/rate-limit/availability errors consistently.
pub(crate) async fn ensure_success(
    provider: ProviderId,
    response: Response,
) -> Result<Response, ProviderError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }

    if status == StatusCode::UNAUTHORIZED {
        return Err(ProviderError::AuthExpired { provider });
    }

    if status == StatusCode::FORBIDDEN {
        let body = response.text().await.unwrap_or_default();
        let lower = body.to_ascii_lowercase();
        if lower.contains("invalid_token")
            || lower.contains("token expired")
            || lower.contains("not authenticated")
            || lower.contains("unauthenticated")
        {
            return Err(ProviderError::AuthExpired { provider });
        }
        return Err(ProviderError::StreamUnavailable {
            provider,
            reason: "HTTP 403 Forbidden".to_owned(),
        });
    }

    if status == StatusCode::TOO_MANY_REQUESTS {
        let retry_after_secs = parse_retry_after(&response);
        return Err(ProviderError::RateLimited {
            provider,
            retry_after_secs,
        });
    }

    if status == StatusCode::NOT_FOUND
        || status == StatusCode::GONE
        || status == StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS
    {
        return Err(ProviderError::StreamUnavailable {
            provider,
            reason: format!("HTTP {}", status.as_u16()),
        });
    }

    let body = response.text().await.unwrap_or_default();
    let snippet: String = body.chars().take(200).collect();
    Err(ProviderError::InvalidResponse {
        provider,
        details: format!("HTTP {}: {}", status.as_u16(), snippet),
    })
}

/// Validates response status and deserializes JSON payload.
pub(crate) async fn decode_json<T: DeserializeOwned>(
    provider: ProviderId,
    response: Response,
) -> Result<T, ProviderError> {
    let ok_response = ensure_success(provider, response).await?;
    ok_response
        .json::<T>()
        .await
        .map_err(|err| ProviderError::InvalidResponse {
            provider,
            details: format!("JSON decode failed: {err}"),
        })
}
