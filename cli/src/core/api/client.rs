//! HTTP plumbing: server address, credentials and error messages.

use serde::de::DeserializeOwned;

use crate::core::text::printable;

/// Everything a request needs: where to send it and who is sending it.
#[derive(Clone)]
pub struct Session {
    pub server: String,
    pub token: String,
    client: reqwest::Client,
}

impl Session {
    pub fn new(server: &str, token: String) -> Result<Self, String> {
        validate_server_url(server)?;
        Ok(Self {
            server: server.trim_end_matches('/').to_string(),
            token,
            client: http_client()?,
        })
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.server)
    }

    pub fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.get(self.url(path)).bearer_auth(&self.token)
    }

    pub fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.post(self.url(path)).bearer_auth(&self.token)
    }

    pub fn put(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.put(self.url(path)).bearer_auth(&self.token)
    }

    pub fn patch(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.patch(self.url(path)).bearer_auth(&self.token)
    }

    pub fn delete(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.delete(self.url(path)).bearer_auth(&self.token)
    }
}

/// Hosted Envbyte API, used when `ENVBYTE_SERVER` is not set.
pub const DEFAULT_SERVER: &str = "https://api.envbyte.trackedge.in";

/// The server named by `ENVBYTE_SERVER`, if it is set.
pub fn configured_server() -> Option<String> {
    std::env::var("ENVBYTE_SERVER")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
}

/// Server address. Override with `ENVBYTE_SERVER`.
pub fn server_url() -> String {
    configured_server().unwrap_or_else(|| DEFAULT_SERVER.to_string())
}

/// Never follows redirects: a password or refresh token in a request body
/// would be sent again to wherever the redirect points.
pub fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .user_agent(concat!("envbyte/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("Could not initialize HTTP client: {e}"))
}

/// Refuses to send credentials in the clear to anything but a local server.
pub fn validate_server_url(value: &str) -> Result<(), String> {
    let url = reqwest::Url::parse(value).map_err(|e| format!("Invalid Envbyte server URL: {e}"))?;
    // `https://api.envbyte.trackedge.in@example.com` is a page on example.com
    // that reads like ours.
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Envbyte server URL must not contain a username or password.".to_string());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Envbyte server URL must not contain '?' or '#'.".to_string());
    }
    match url.scheme() {
        "https" => Ok(()),
        "http" if matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1")) => Ok(()),
        "http" => {
            Err("Refusing to send credentials over plain HTTP to a remote server.".to_string())
        }
        _ => Err(
            "Envbyte server URL must use HTTPS (HTTP is allowed only for localhost).".to_string(),
        ),
    }
}

/// One spelling per server, so that the same address always compares equal.
pub fn normalize_server_url(value: &str) -> Result<String, String> {
    validate_server_url(value)?;
    let url = reqwest::Url::parse(value).map_err(|e| format!("Invalid Envbyte server URL: {e}"))?;
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Sends a request and decodes a successful JSON body, turning any failure
/// into a message worth showing a user.
pub async fn send_json<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    action: &str,
) -> Result<T, String> {
    let response = request
        .send()
        .await
        .map_err(|e| format!("{action} failed: {e}"))?;
    if !response.status().is_success() {
        return Err(describe_error(response, action).await);
    }
    response
        .json::<T>()
        .await
        .map_err(|e| format!("{action} returned an unexpected response: {e}"))
}

/// Sends a request and ignores the body, for endpoints that only signal
/// success.
pub async fn send(request: reqwest::RequestBuilder, action: &str) -> Result<(), String> {
    let response = request
        .send()
        .await
        .map_err(|e| format!("{action} failed: {e}"))?;
    if !response.status().is_success() {
        return Err(describe_error(response, action).await);
    }
    Ok(())
}

pub async fn describe_error(response: reqwest::Response, action: &str) -> String {
    let status = response.status();
    if status.is_redirection() {
        return format!(
            "{action} failed ({status}): the server redirects to another address, which Envbyte \
             does not follow. Check the server URL."
        );
    }
    if session_was_refused(status, response.url().path()) {
        return format!(
            "{action} failed ({status}): the server no longer accepts this sign-in, for example \
             because the password was reset. Run `envbyte login`."
        );
    }
    let body = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| {
            value["error"]
                .as_str()
                .or_else(|| value["message"].as_str())
                .map(String::from)
        })
        .unwrap_or_else(|| {
            let mut safe: String = body.chars().take(500).collect();
            if safe.is_empty() {
                safe = "the server returned no details".to_string();
            }
            safe
        });
    format!("{action} failed ({status}): {}", printable(&message))
}

/// Whether a request failed because of the session it was made with. Only
/// signing in goes to `/auth/`, and a 401 there is about what was typed.
fn session_was_refused(status: reqwest::StatusCode, path: &str) -> bool {
    status == reqwest::StatusCode::UNAUTHORIZED && !path.contains("/auth/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_an_ended_session_from_a_wrong_password() {
        use reqwest::StatusCode;
        assert!(session_was_refused(StatusCode::UNAUTHORIZED, "/users/me"));
        assert!(!session_was_refused(
            StatusCode::UNAUTHORIZED,
            "/auth/login"
        ));
        assert!(!session_was_refused(StatusCode::FORBIDDEN, "/users/me"));
    }

    #[test]
    fn rejects_insecure_remote_server_urls() {
        assert!(validate_server_url("https://api.envbyte.dev").is_ok());
        assert!(validate_server_url("http://localhost:3030").is_ok());
        assert!(validate_server_url("http://127.0.0.1:3030").is_ok());
        assert!(validate_server_url("http://api.envbyte.dev").is_err());
        assert!(validate_server_url("file:///tmp/socket").is_err());
    }

    #[test]
    fn rejects_server_urls_that_disguise_their_host() {
        for value in [
            "https://api.envbyte.trackedge.in@example.com",
            "https://user:password@example.com",
            "https://example.com/?next=",
            "https://example.com/#",
        ] {
            assert!(validate_server_url(value).is_err(), "accepted {value}");
        }
    }

    #[test]
    fn one_server_has_one_spelling() {
        let canonical = normalize_server_url("https://api.example.com").unwrap();
        for same in [
            "https://api.example.com/",
            "https://API.example.com",
            "https://api.example.com:443",
        ] {
            assert_eq!(normalize_server_url(same).unwrap(), canonical);
        }
        for other in [
            "https://api.example.com.evil.example",
            "https://api.example.com:8443",
            "https://api.example.com/other",
            "https://example.com",
        ] {
            assert_ne!(normalize_server_url(other).unwrap(), canonical);
        }
    }

    #[test]
    fn builds_urls_without_double_slashes() {
        let session = Session::new("https://api.envbyte.dev/", "token".to_string()).unwrap();
        assert_eq!(session.url("/projects"), "https://api.envbyte.dev/projects");
    }
}
