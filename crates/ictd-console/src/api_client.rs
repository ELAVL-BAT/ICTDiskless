//! Blocking localhost REST API client using `ureq` with Bearer token authentication.

use ictd_api::dto::{
    ApiErrorEnvelope, ClientActionRequest, ClientDto, CommitSessionRequest, CreateClientRequest,
    CreateEmptyImageRequest, EventDto, ImageDto, ImageSessionDto, ImportImageRequest, InterfaceDto,
    JobStartedResponse, JobStatusDto, SettingsResponse, StartSessionRequest, StatusResponse,
    UpdateClientRequest,
};
use ictd_common::Config;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// HTTP client targeting `http://127.0.0.1:<admin_api_port>/api/v1/...`.
#[derive(Clone)]
pub struct ApiClient {
    agent: ureq::Agent,
    base_url: String,
    auth_header: String,
}

#[derive(Debug, Deserialize)]
struct PrepareClientsResponse {
    queued: usize,
}

impl ApiClient {
    /// Constructs a new `ApiClient` for `127.0.0.1:<port>` with the given Bearer token.
    #[must_use]
    pub fn new(port: u16, token: impl Into<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(Duration::from_secs(10))
            .timeout_write(Duration::from_secs(10))
            .build();
        Self {
            agent,
            base_url: build_base_url(port),
            auth_header: format!("Bearer {}", token.into()),
        }
    }

    #[must_use]
    pub fn endpoint_url(&self, endpoint: &str) -> String {
        build_api_url(&self.base_url, endpoint)
    }

    pub fn get_status(&self) -> Result<StatusResponse, String> {
        self.get_json("status")
    }

    pub fn list_clients(&self) -> Result<Vec<ClientDto>, String> {
        self.get_json("clients")
    }

    pub fn create_client(&self, req: &CreateClientRequest) -> Result<ClientDto, String> {
        self.send_json("POST", "clients", req)
    }

    pub fn update_client(&self, id: i64, req: &UpdateClientRequest) -> Result<ClientDto, String> {
        self.send_json("PATCH", &format!("clients/{id}"), req)
    }

    pub fn delete_client(&self, id: i64) -> Result<(), String> {
        self.send_empty("DELETE", &format!("clients/{id}"))
    }

    pub fn client_action(
        &self,
        id: i64,
        action: &str,
        body: Option<&ClientActionRequest>,
    ) -> Result<(), String> {
        let endpoint = format!("clients/{id}/actions/{action}");
        match body {
            Some(payload) => self.send_json_no_body_resp("POST", &endpoint, payload),
            None => self.send_empty("POST", &endpoint),
        }
    }

    pub fn list_images(&self) -> Result<Vec<ImageDto>, String> {
        self.get_json("images")
    }

    pub fn create_empty_image(&self, req: &CreateEmptyImageRequest) -> Result<ImageDto, String> {
        self.send_json("POST", "images", req)
    }

    pub fn import_image(&self, req: &ImportImageRequest) -> Result<JobStartedResponse, String> {
        self.send_json("POST", "images/import", req)
    }

    pub fn activate_version(&self, image_id: i64, version_id: i64) -> Result<(), String> {
        self.send_empty(
            "POST",
            &format!("images/{image_id}/versions/{version_id}/activate"),
        )
    }

    pub fn retire_version(&self, image_id: i64, version_id: i64) -> Result<(), String> {
        self.send_empty(
            "POST",
            &format!("images/{image_id}/versions/{version_id}/retire"),
        )
    }

    pub fn prepare_clients(&self, image_id: i64) -> Result<usize, String> {
        let resp: PrepareClientsResponse =
            self.post_empty_json(&format!("images/{image_id}/prepare-clients"))?;
        Ok(resp.queued)
    }

    pub fn start_session(
        &self,
        image_id: i64,
        req: &StartSessionRequest,
    ) -> Result<ImageSessionDto, String> {
        self.send_json("POST", &format!("images/{image_id}/sessions"), req)
    }

    pub fn commit_session(
        &self,
        image_id: i64,
        session_id: i64,
        req: &CommitSessionRequest,
    ) -> Result<JobStartedResponse, String> {
        self.send_json(
            "POST",
            &format!("images/{image_id}/sessions/{session_id}/commit"),
            req,
        )
    }

    pub fn discard_session(&self, image_id: i64, session_id: i64) -> Result<(), String> {
        self.send_empty(
            "POST",
            &format!("images/{image_id}/sessions/{session_id}/discard"),
        )
    }

    pub fn get_job(&self, job_id: &str) -> Result<JobStatusDto, String> {
        self.get_json(&format!("jobs/{job_id}"))
    }

    pub fn list_events(&self, limit: usize) -> Result<Vec<EventDto>, String> {
        self.get_json(&format!("events?limit={limit}"))
    }

    pub fn list_interfaces(&self) -> Result<Vec<InterfaceDto>, String> {
        self.get_json("network/interfaces")
    }

    pub fn get_settings(&self) -> Result<SettingsResponse, String> {
        self.get_json("settings")
    }

    pub fn put_settings(&self, cfg: &Config) -> Result<SettingsResponse, String> {
        self.send_json("PUT", "settings", cfg)
    }

    fn get_json<T: DeserializeOwned>(&self, endpoint: &str) -> Result<T, String> {
        let url = self.endpoint_url(endpoint);
        let resp = self
            .agent
            .get(&url)
            .set("Authorization", &self.auth_header)
            .call()
            .map_err(|e| self.format_ureq_error(e))?;
        resp.into_json::<T>()
            .map_err(|e| format!("Failed to parse JSON from {url}: {e}"))
    }

    fn post_empty_json<T: DeserializeOwned>(&self, endpoint: &str) -> Result<T, String> {
        let url = self.endpoint_url(endpoint);
        let resp = self
            .agent
            .post(&url)
            .set("Authorization", &self.auth_header)
            .call()
            .map_err(|e| self.format_ureq_error(e))?;
        resp.into_json::<T>()
            .map_err(|e| format!("Failed to parse JSON from {url}: {e}"))
    }

    fn send_json<B: Serialize, T: DeserializeOwned>(
        &self,
        method: &str,
        endpoint: &str,
        body: &B,
    ) -> Result<T, String> {
        let url = self.endpoint_url(endpoint);
        let json_val = serde_json::to_value(body)
            .map_err(|e| format!("Failed to serialize request body: {e}"))?;
        let resp = self
            .agent
            .request(method, &url)
            .set("Authorization", &self.auth_header)
            .send_json(json_val)
            .map_err(|e| self.format_ureq_error(e))?;
        resp.into_json::<T>()
            .map_err(|e| format!("Failed to parse JSON from {url}: {e}"))
    }

    fn send_json_no_body_resp<B: Serialize>(
        &self,
        method: &str,
        endpoint: &str,
        body: &B,
    ) -> Result<(), String> {
        let url = self.endpoint_url(endpoint);
        let json_val = serde_json::to_value(body)
            .map_err(|e| format!("Failed to serialize request body: {e}"))?;
        self.agent
            .request(method, &url)
            .set("Authorization", &self.auth_header)
            .send_json(json_val)
            .map_err(|e| self.format_ureq_error(e))?;
        Ok(())
    }

    fn send_empty(&self, method: &str, endpoint: &str) -> Result<(), String> {
        let url = self.endpoint_url(endpoint);
        self.agent
            .request(method, &url)
            .set("Authorization", &self.auth_header)
            .call()
            .map_err(|e| self.format_ureq_error(e))?;
        Ok(())
    }

    fn format_ureq_error(&self, err: ureq::Error) -> String {
        match err {
            ureq::Error::Status(status, response) => {
                let body = response.into_string().unwrap_or_default();
                format_http_error(status, &body)
            }
            ureq::Error::Transport(transport) => {
                format!("Cannot reach server at {} ({transport})", self.base_url)
            }
        }
    }
}

/// Builds the localhost Admin API base URL (`http://127.0.0.1:<port>`).
#[must_use]
pub fn build_base_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// Builds a full `/api/v1/<endpoint>` URL from `base_url` and `endpoint`.
#[must_use]
pub fn build_api_url(base_url: &str, endpoint: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let ep = endpoint
        .trim_start_matches('/')
        .strip_prefix("api/v1/")
        .unwrap_or_else(|| endpoint.trim_start_matches('/'));
    format!("{base}/api/v1/{ep}")
}

/// Extracts a human-readable message from an HTTP error status and optional JSON envelope.
#[must_use]
pub fn format_http_error(status: u16, body: &str) -> String {
    if let Ok(env) = serde_json::from_str::<ApiErrorEnvelope>(body) {
        return format!("{} ({}): {}", env.error.code, status, env.error.message);
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {trimmed}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_localhost_api_urls() {
        assert_eq!(build_base_url(9180), "http://127.0.0.1:9180");
        let client = ApiClient::new(9180, "secret-token");
        assert_eq!(
            client.endpoint_url("status"),
            "http://127.0.0.1:9180/api/v1/status"
        );
        assert_eq!(
            client.endpoint_url("/clients/42/actions/wake"),
            "http://127.0.0.1:9180/api/v1/clients/42/actions/wake"
        );
        assert_eq!(
            client.endpoint_url("/api/v1/images/import"),
            "http://127.0.0.1:9180/api/v1/images/import"
        );
    }

    #[test]
    fn formats_api_error_envelope_cleanly() {
        let json = r#"{"error":{"code":"NAME_TAKEN","message":"Name LAB1-PC01 is already used"}}"#;
        assert_eq!(
            format_http_error(409, json),
            "NAME_TAKEN (409): Name LAB1-PC01 is already used"
        );
        assert_eq!(format_http_error(500, ""), "HTTP 500");
    }
}
