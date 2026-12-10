//! Push notifications via FCM (HTTP v1) or a self-hosted ntfy server.
//!
//! The server never sees message plaintext, so payloads carry only routing
//! metadata. FCM is data-only unless a generic fallback notification is
//! enabled. For ntfy:
//!
//! * a **topic token** (`my-random-topic`) is published as a short generic
//!   text notification by the ntfy Android app;
//! * a **full endpoint URL** (`https://ntfy.example.com/up/...`, as issued by a
//!   UnifiedPush distributor) receives the JSON payload and lets the client
//!   build its own notification.

use crate::settings::{PushProvider, Settings};
use crate::state::AppState;
use bytes::Bytes;
use form_urlencoded::Serializer;
use futures_util::StreamExt;
use futures_util::stream;
use http::{HeaderName, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::Method;
use hyper_util::rt::TokioIo;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use messenger_domain::{MAX_PUSH_PROVIDER_LEN, MAX_PUSH_TOKEN_LEN, now_ms};
use messenger_store::PushTokenRow;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_rustls::TlsConnector;
use url::Url;

const FCM_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const JWT_LIFETIME_SECS: i64 = 3_600;
/// Refresh the OAuth token this long before it actually expires.
const TOKEN_REFRESH_MARGIN_MS: i64 = 60_000;
/// ntfy topic names are limited to 64 characters.
const NTFY_TOPIC_MAX_LEN: usize = 64;

#[derive(Debug, Deserialize)]
struct ServiceAccount {
    #[serde(default)]
    project_id: Option<String>,
    client_email: String,
    private_key: String,
    #[serde(default = "default_token_uri")]
    token_uri: String,
}

fn default_token_uri() -> String {
    "https://oauth2.googleapis.com/token".to_string()
}

struct FcmConfig {
    project_id: String,
    client_email: String,
    private_key: String,
    token_uri: Url,
    endpoint: Url,
    fallback_notification: bool,
    android_channel_id: Option<String>,
    ttl_secs: i64,
}

struct NtfyConfig {
    base_url: Url,
    access_token: Option<String>,
    priority: i64,
    tags: Vec<String>,
}

struct CachedToken {
    value: String,
    expires_at: i64,
}

struct PushHttp {
    tls: Arc<ClientConfig>,
}

struct HttpResponse {
    status: StatusCode,
    body: Bytes,
}

impl PushHttp {
    fn new() -> Result<Self, String> {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|error| format!("cannot build the TLS client config: {error}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            tls: Arc::new(config),
        })
    }

    async fn post(
        &self,
        url: &Url,
        headers: &[(HeaderName, String)],
        body: Vec<u8>,
    ) -> Result<HttpResponse, String> {
        let scheme = url.scheme();
        if scheme != "http" && scheme != "https" {
            return Err(format!("unsupported push URL scheme: {scheme}"));
        }
        let host = url
            .host_str()
            .ok_or_else(|| format!("push endpoint has no host: {url}"))?
            .to_string();
        let port = url
            .port_or_known_default()
            .ok_or_else(|| format!("push endpoint has no port: {url}"))?;

        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|error| format!("cannot connect to {host}:{port}: {error}"))?;
        if scheme == "https" {
            let server_name = ServerName::try_from(host.clone())
                .map_err(|error| format!("invalid TLS server name {host}: {error}"))?;
            let tls = TlsConnector::from(self.tls.clone())
                .connect(server_name, tcp)
                .await
                .map_err(|error| format!("TLS handshake with {host} failed: {error}"))?;
            send_over(tls, url, host, headers, body).await
        } else {
            send_over(tcp, url, host, headers, body).await
        }
    }
}

async fn send_over<I>(
    io: I,
    url: &Url,
    host: String,
    headers: &[(HeaderName, String)],
    body: Vec<u8>,
) -> Result<HttpResponse, String>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|error| format!("HTTP handshake with {host} failed: {error}"))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });

    let path = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    };
    let host_header = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.clone(),
    };
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, host_header)
        .header(header::CONTENT_LENGTH, body.len().to_string());
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let request = builder
        .body(Full::new(Bytes::from(body)))
        .map_err(|error| format!("cannot build push request: {error}"))?;

    let response = sender
        .send_request(request)
        .await
        .map_err(|error| format!("push request to {host} failed: {error}"))?;
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .map_err(|error| format!("cannot read push response from {host}: {error}"))?
        .to_bytes();
    Ok(HttpResponse { status, body })
}

enum Backend {
    Fcm(Box<FcmBackend>),
    Ntfy(Box<NtfyBackend>),
}

impl Backend {
    async fn send(
        &self,
        target: &PushTokenRow,
        data: &Value,
        notification: &Option<Value>,
    ) -> Result<(), SendFailure> {
        match self {
            Backend::Fcm(fcm) => fcm.send(target, data, notification).await,
            Backend::Ntfy(ntfy) => ntfy.send(target, data).await,
        }
    }
}

struct FcmBackend {
    config: FcmConfig,
    http: PushHttp,
    token: Mutex<Option<CachedToken>>,
}

impl FcmBackend {
    fn build(settings: &Settings) -> Result<Self, String> {
        let raw = match (
            &settings.fcm_service_account_file,
            &settings.fcm_service_account_json,
        ) {
            (Some(path), _) => std::fs::read_to_string(path).map_err(|error| {
                format!(
                    "cannot read FCM_SERVICE_ACCOUNT_FILE {}: {error}",
                    path.display()
                )
            })?,
            (None, Some(json)) => json.clone(),
            (None, None) => {
                return Err("set FCM_SERVICE_ACCOUNT_FILE or FCM_SERVICE_ACCOUNT_JSON".to_string());
            }
        };
        let account: ServiceAccount = serde_json::from_str(&raw)
            .map_err(|error| format!("invalid service-account JSON: {error}"))?;
        if account.client_email.trim().is_empty() {
            return Err("service account has no client_email".to_string());
        }
        if account.private_key.trim().is_empty() {
            return Err("service account has no private_key".to_string());
        }
        let project_id = settings
            .fcm_project_id
            .clone()
            .or(account.project_id)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                "set FCM_PROJECT_ID or include project_id in the service account".to_string()
            })?;
        let token_uri = Url::parse(&account.token_uri)
            .map_err(|error| format!("invalid token_uri in service account: {error}"))?;
        let endpoint = Url::parse(&settings.fcm_endpoint)
            .map_err(|error| format!("invalid FCM_ENDPOINT: {error}"))?;
        if token_uri.scheme() != "https" {
            return Err("service-account token_uri must use https".to_string());
        }
        if endpoint.scheme() != "https" {
            return Err("FCM_ENDPOINT must use https".to_string());
        }

        Ok(Self {
            config: FcmConfig {
                project_id,
                client_email: account.client_email,
                private_key: account.private_key,
                token_uri,
                endpoint,
                fallback_notification: settings.push_fallback_notification,
                android_channel_id: settings.push_android_channel_id.clone(),
                ttl_secs: settings.push_ttl_secs.max(0),
            },
            http: PushHttp::new()?,
            token: Mutex::new(None),
        })
    }

    async fn send(
        &self,
        target: &PushTokenRow,
        data: &Value,
        notification: &Option<Value>,
    ) -> Result<(), SendFailure> {
        let mut access_token = self
            .access_token(false)
            .await
            .map_err(SendFailure::Transient)?;
        match self
            .send_message(&access_token, &target.token, data, notification)
            .await
        {
            Err(SendFailure::Unauthorized) => {
                access_token = self
                    .access_token(true)
                    .await
                    .map_err(SendFailure::Transient)?;
                self.send_message(&access_token, &target.token, data, notification)
                    .await
            }
            other => other,
        }
    }

    async fn access_token(&self, force_refresh: bool) -> Result<String, String> {
        let mut cached = self.token.lock().await;
        if !force_refresh
            && let Some(token) = cached.as_ref()
            && token.expires_at - TOKEN_REFRESH_MARGIN_MS > now_ms()
        {
            return Ok(token.value.clone());
        }

        let issued_at = now_ms() / 1000;
        let claims = AssertionClaims {
            iss: self.config.client_email.clone(),
            scope: FCM_SCOPE.to_string(),
            aud: self.config.token_uri.as_str().to_string(),
            iat: issued_at,
            exp: issued_at + JWT_LIFETIME_SECS,
        };
        let key = EncodingKey::from_rsa_pem(self.config.private_key.as_bytes())
            .map_err(|error| format!("invalid service-account private key: {error}"))?;
        let assertion = encode(&Header::new(Algorithm::RS256), &claims, &key)
            .map_err(|error| format!("cannot sign FCM assertion: {error}"))?;
        let body = Serializer::new(String::new())
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
            .append_pair("assertion", &assertion)
            .finish();

        let response = self
            .http
            .post(
                &self.config.token_uri,
                &[(
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded".to_string(),
                )],
                body.into_bytes(),
            )
            .await?;
        if !response.status.is_success() {
            return Err(format!(
                "FCM token endpoint returned {}: {}",
                response.status,
                truncate(&String::from_utf8_lossy(&response.body), 300)
            ));
        }
        let parsed: TokenResponse = serde_json::from_slice(&response.body)
            .map_err(|error| format!("invalid FCM token response: {error}"))?;
        let expires_in = if parsed.expires_in > 0 {
            parsed.expires_in
        } else {
            JWT_LIFETIME_SECS
        };
        *cached = Some(CachedToken {
            value: parsed.access_token.clone(),
            expires_at: now_ms() + expires_in * 1000,
        });
        Ok(parsed.access_token)
    }

    async fn send_message(
        &self,
        access_token: &str,
        device_token: &str,
        data: &Value,
        notification: &Option<Value>,
    ) -> Result<(), SendFailure> {
        let url = Url::parse(&format!(
            "{}/v1/projects/{}/messages:send",
            self.config.endpoint.as_str().trim_end_matches('/'),
            self.config.project_id
        ))
        .map_err(|error| SendFailure::Transient(format!("invalid FCM endpoint: {error}")))?;

        let mut message = json!({
            "token": device_token,
            "data": data,
            "android": {
                "priority": "high",
                "ttl": format!("{}s", self.config.ttl_secs),
            },
        });
        if let Some(notification) = notification {
            message["notification"] = notification.clone();
            if let Some(channel_id) = &self.config.android_channel_id {
                message["android"]["notification"] = json!({ "channel_id": channel_id });
            }
        }
        let body = serde_json::to_vec(&json!({ "message": message }))
            .map_err(|error| SendFailure::Transient(format!("cannot encode push: {error}")))?;

        let response = self
            .http
            .post(
                &url,
                &[(header::AUTHORIZATION, format!("Bearer {access_token}"))],
                body,
            )
            .await
            .map_err(SendFailure::Transient)?;

        if response.status.is_success() {
            return Ok(());
        }
        // Never let a provider echo the device token into the server log.
        let text = String::from_utf8_lossy(&response.body).replace(device_token, "<redacted>");
        if response.status == StatusCode::UNAUTHORIZED {
            return Err(SendFailure::Unauthorized);
        }
        if is_unregistered(&text) {
            return Err(SendFailure::Unregistered);
        }
        Err(SendFailure::Transient(format!(
            "FCM returned {}: {}",
            response.status,
            truncate(&text, 300)
        )))
    }
}

struct NtfyBackend {
    config: NtfyConfig,
    http: PushHttp,
}

impl NtfyBackend {
    fn build(settings: &Settings) -> Result<Self, String> {
        let raw = settings
            .ntfy_url
            .as_deref()
            .ok_or_else(|| "set NTFY_URL when PUSH_PROVIDER=ntfy".to_string())?;
        let base_url = Url::parse(raw).map_err(|error| format!("invalid NTFY_URL: {error}"))?;
        if base_url.scheme() != "http" && base_url.scheme() != "https" {
            return Err("NTFY_URL must use http or https".to_string());
        }
        if base_url.host_str().is_none() {
            return Err("NTFY_URL has no host".to_string());
        }
        let tags = if settings.ntfy_tags.is_empty() {
            vec!["speech_balloon".to_string()]
        } else {
            settings.ntfy_tags.clone()
        };
        Ok(Self {
            config: NtfyConfig {
                base_url,
                access_token: settings.ntfy_token.clone(),
                priority: settings.ntfy_priority.clamp(1, 5),
                tags,
            },
            http: PushHttp::new()?,
        })
    }

    /// Accepts either a safe topic name or a full endpoint URL on the same
    /// origin as `NTFY_URL` (the UnifiedPush distributor's endpoint).
    fn validate_token(&self, token: &str) -> Result<String, String> {
        let token = token.trim();
        if token.len() > MAX_PUSH_TOKEN_LEN {
            return Err(format!("token must be at most {MAX_PUSH_TOKEN_LEN} bytes"));
        }
        if token.starts_with("http://") || token.starts_with("https://") {
            let url =
                Url::parse(token).map_err(|error| format!("invalid ntfy endpoint: {error}"))?;
            if url.scheme() != self.config.base_url.scheme()
                || url.host_str() != self.config.base_url.host_str()
                || url.port_or_known_default() != self.config.base_url.port_or_known_default()
            {
                return Err(
                    "ntfy endpoint must use the same scheme, host and port as NTFY_URL".to_string(),
                );
            }
            return Ok(url.to_string());
        }
        validate_ntfy_topic(token)?;
        Ok(token.to_string())
    }

    async fn send(&self, target: &PushTokenRow, data: &Value) -> Result<(), SendFailure> {
        let endpoint = target.token.starts_with("http://") || target.token.starts_with("https://");
        let url = if endpoint {
            Url::parse(&target.token).map_err(|error| {
                SendFailure::Transient(format!("invalid ntfy endpoint: {error}"))
            })?
        } else {
            build_ntfy_topic_url(&self.config.base_url, &target.token)?
        };

        let mut headers = vec![
            (
                header::CONTENT_TYPE,
                if endpoint {
                    "application/json".to_string()
                } else {
                    "text/plain; charset=utf-8".to_string()
                },
            ),
            (
                HeaderName::from_static("title"),
                "PrivateMessenger".to_string(),
            ),
            (
                HeaderName::from_static("priority"),
                self.config.priority.to_string(),
            ),
            (HeaderName::from_static("cache"), "no".to_string()),
        ];
        if !self.config.tags.is_empty() {
            headers.push((HeaderName::from_static("tags"), self.config.tags.join(",")));
        }
        if endpoint {
            // Tell the ntfy Android app this is a UnifiedPush payload: forward
            // it to the registered application instead of displaying JSON.
            headers.push((HeaderName::from_static("x-unifiedpush"), "1".to_string()));
        }
        if let Some(access_token) = &self.config.access_token {
            headers.push((header::AUTHORIZATION, format!("Bearer {access_token}")));
        }

        let body = if endpoint {
            serde_json::to_vec(data)
                .map_err(|error| SendFailure::Transient(format!("cannot encode push: {error}")))?
        } else {
            notification_text(data).as_bytes().to_vec()
        };

        let response = self
            .http
            .post(&url, &headers, body)
            .await
            .map_err(SendFailure::Transient)?;
        if response.status.is_success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&response.body).replace(&target.token, "<redacted>");
        if response.status == StatusCode::UNAUTHORIZED || response.status == StatusCode::FORBIDDEN {
            return Err(SendFailure::Unauthorized);
        }
        if response.status == StatusCode::NOT_FOUND || response.status == StatusCode::GONE {
            return Err(SendFailure::Unregistered);
        }
        Err(SendFailure::Transient(format!(
            "ntfy returned {}: {}",
            response.status,
            truncate(&text, 300)
        )))
    }
}

/// One push notification job for a newly stored message.
pub struct NewMessagePush {
    pub chat_id: i64,
    pub message_id: i64,
    pub sender_id: i64,
    pub created_at: i64,
    pub comment_on: Option<i64>,
    pub reply_to: Vec<i64>,
    /// `(recipient_user_id, device_pk)` pairs that just received an envelope.
    pub devices: Vec<(i64, i64)>,
    /// For comments, only notify these users (post author / reply author).
    pub only_user_ids: Option<Vec<i64>>,
}

pub struct PushService {
    backend: Option<Backend>,
    provider: PushProvider,
    max_recipients: i64,
    max_concurrency: usize,
}

impl PushService {
    /// Builds the service from settings. A misconfigured but enabled provider
    /// is logged loudly and disables push instead of failing startup.
    pub fn from_settings(settings: &Settings) -> Self {
        let provider = settings.push_provider;
        let backend = match provider {
            PushProvider::None => None,
            PushProvider::Fcm => match FcmBackend::build(settings) {
                Ok(backend) => Some(Backend::Fcm(Box::new(backend))),
                Err(error) => {
                    tracing::error!(
                        %error,
                        "push notifications are disabled: invalid FCM configuration"
                    );
                    None
                }
            },
            PushProvider::Ntfy => match NtfyBackend::build(settings) {
                Ok(backend) => Some(Backend::Ntfy(Box::new(backend))),
                Err(error) => {
                    tracing::error!(
                        %error,
                        "push notifications are disabled: invalid ntfy configuration"
                    );
                    None
                }
            },
        };
        Self {
            backend,
            provider,
            max_recipients: settings.push_max_recipients.max(1),
            max_concurrency: settings.push_max_concurrency.max(1),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.backend.is_some()
    }

    pub fn provider_name(&self) -> &'static str {
        self.provider.as_str()
    }

    /// Validates a registration against the active backend and returns the
    /// canonical `(provider, token)` pair to store.
    pub fn validate_registration(
        &self,
        provider: Option<&str>,
        token: &str,
    ) -> Result<(String, String), String> {
        let requested = provider
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(self.provider.as_str());
        if requested.len() > MAX_PUSH_PROVIDER_LEN {
            return Err("unsupported push provider".to_string());
        }
        let parsed = PushProvider::parse(requested)
            .ok_or_else(|| "unsupported push provider (expected fcm or ntfy)".to_string())?;
        if parsed != self.provider {
            return Err(format!(
                "push provider '{}' is not enabled",
                parsed.as_str()
            ));
        }
        let Some(backend) = &self.backend else {
            return Err("push notifications are not configured".to_string());
        };
        let token = match backend {
            Backend::Fcm(_) => validate_fcm_token(token)?,
            Backend::Ntfy(ntfy) => ntfy.validate_token(token)?,
        };
        Ok((self.provider.as_str().to_string(), token))
    }

    /// Fire-and-forget delivery so the HTTP send path is not blocked by the
    /// push provider.
    pub fn spawn_notify_new_message(self: &Arc<Self>, state: &AppState, notice: NewMessagePush) {
        if !self.is_enabled() {
            return;
        }
        let push = Arc::clone(self);
        let state = state.clone();
        tokio::spawn(async move {
            push.notify_new_message(&state, notice).await;
        });
    }

    /// Notifies the recipient's devices about new sealed-sender envelopes. The
    /// payload is generic because the server does not know the sender or chat.
    pub fn spawn_notify_sealed(
        self: &Arc<Self>,
        state: &AppState,
        recipient_user_id: i64,
        device_pks: Vec<i64>,
    ) {
        if !self.is_enabled() || device_pks.is_empty() {
            return;
        }
        let push = Arc::clone(self);
        let state = state.clone();
        tokio::spawn(async move {
            push.notify_sealed(&state, recipient_user_id, device_pks)
                .await;
        });
    }

    async fn notify_new_message(&self, state: &AppState, notice: NewMessagePush) {
        let wanted: HashSet<(i64, i64)> = notice
            .devices
            .iter()
            .copied()
            .filter(|(user_id, _)| *user_id != notice.sender_id)
            .collect();
        if wanted.is_empty() {
            return;
        }
        if matches!(&notice.only_user_ids, Some(ids) if ids.is_empty()) {
            return;
        }
        let targets = match state
            .store
            .push_tokens_for_chat(
                notice.chat_id,
                notice.only_user_ids.as_deref(),
                self.max_recipients,
            )
            .await
        {
            Ok(targets) => targets,
            Err(error) => {
                tracing::warn!(%error, chat_id = notice.chat_id, "cannot load push recipients");
                return;
            }
        };

        let mut data = json!({
            "type": if notice.comment_on.is_some() { "comment.new" } else { "message.new" },
            "chat_id": notice.chat_id.to_string(),
            "message_id": notice.message_id.to_string(),
            "sender_id": notice.sender_id.to_string(),
            "created_at": notice.created_at.to_string(),
        });
        if let Some(post_id) = notice.comment_on {
            data["comment_on"] = Value::String(post_id.to_string());
        }
        if let Some(first_reply) = notice.reply_to.first() {
            data["reply_to"] = Value::String(first_reply.to_string());
        }
        if !notice.reply_to.is_empty() {
            data["reply_to_ids"] = Value::Array(
                notice
                    .reply_to
                    .iter()
                    .map(|id| Value::String(id.to_string()))
                    .collect(),
            );
        }
        let notification = self.fallback_notification(notice.comment_on.is_some());
        self.deliver(state, targets, &wanted, data, notification)
            .await;
    }

    async fn notify_sealed(&self, state: &AppState, recipient_user_id: i64, device_pks: Vec<i64>) {
        let wanted: HashSet<(i64, i64)> = device_pks
            .iter()
            .map(|device_pk| (recipient_user_id, *device_pk))
            .collect();
        let targets = match state
            .store
            .push_tokens_for_devices(recipient_user_id, &device_pks)
            .await
        {
            Ok(targets) => targets,
            Err(error) => {
                tracing::warn!(%error, user_id = recipient_user_id, "cannot load sealed push recipients");
                return;
            }
        };
        let data = json!({
            "type": "sealed.new",
            "created_at": now_ms().to_string(),
        });
        let notification = self.fallback_notification(false);
        self.deliver(state, targets, &wanted, data, notification)
            .await;
    }

    fn fallback_notification(&self, comment: bool) -> Option<Value> {
        let enabled = matches!(
            &self.backend,
            Some(Backend::Fcm(fcm)) if fcm.config.fallback_notification
        );
        enabled.then(|| {
            json!({
                "title": "PrivateMessenger",
                "body": if comment { "New comment" } else { "New message" },
            })
        })
    }

    async fn deliver(
        &self,
        state: &AppState,
        targets: Vec<PushTokenRow>,
        wanted: &HashSet<(i64, i64)>,
        data: Value,
        notification: Option<Value>,
    ) {
        let Some(backend) = &self.backend else {
            return;
        };
        let provider = self.provider.as_str();
        let targets: Vec<PushTokenRow> = targets
            .into_iter()
            .filter(|target| target.provider == provider)
            .filter(|target| wanted.contains(&(target.user_id, target.device_pk)))
            .filter(|target| !state.hub.is_device_online(target.user_id, target.device_pk))
            .collect();
        if targets.is_empty() {
            return;
        }

        let futures = stream::iter(targets.into_iter().map(|target| {
            let data = data.clone();
            let notification = notification.clone();
            async move {
                let result = backend.send(&target, &data, &notification).await;
                (target, result)
            }
        }))
        .buffer_unordered(self.max_concurrency);

        futures
            .for_each(|(target, result)| async move {
                match result {
                    Ok(()) => {}
                    Err(SendFailure::Unregistered) => {
                        tracing::info!(
                            user_id = target.user_id,
                            device_pk = target.device_pk,
                            "removing unregistered push token"
                        );
                        if let Err(error) =
                            state.store.delete_push_token_by_token(&target.token).await
                        {
                            tracing::warn!(%error, "cannot delete unregistered push token");
                        }
                    }
                    Err(SendFailure::Unauthorized) => {
                        tracing::warn!(
                            user_id = target.user_id,
                            device_pk = target.device_pk,
                            "push provider rejected credentials"
                        );
                    }
                    Err(SendFailure::Transient(message)) => {
                        tracing::warn!(
                            user_id = target.user_id,
                            device_pk = target.device_pk,
                            %message,
                            "push delivery failed"
                        );
                    }
                }
            })
            .await;
    }
}

#[derive(Serialize)]
struct AssertionClaims {
    iss: String,
    scope: String,
    aud: String,
    iat: i64,
    exp: i64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: i64,
}

enum SendFailure {
    /// The token no longer exists at the provider; delete it.
    Unregistered,
    /// The provider rejected credentials; keep the token and log.
    Unauthorized,
    /// Network/provider error; keep the token and try again later.
    Transient(String),
}

fn validate_fcm_token(token: &str) -> Result<String, String> {
    let token = token.trim();
    if token.is_empty()
        || token.len() > MAX_PUSH_TOKEN_LEN
        || token.chars().any(|character| character.is_control())
    {
        return Err(format!(
            "token must be 1..={MAX_PUSH_TOKEN_LEN} printable bytes"
        ));
    }
    Ok(token.to_string())
}

fn validate_ntfy_topic(topic: &str) -> Result<(), String> {
    if topic.is_empty() || topic.len() > NTFY_TOPIC_MAX_LEN {
        return Err(format!("ntfy topic must be 1..={NTFY_TOPIC_MAX_LEN} bytes"));
    }
    if !topic
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_')
    {
        return Err("ntfy topic may contain only letters, digits, '-' and '_'".to_string());
    }
    Ok(())
}

fn build_ntfy_topic_url(base: &Url, topic: &str) -> Result<Url, SendFailure> {
    validate_ntfy_topic(topic).map_err(SendFailure::Transient)?;
    let mut url = base.clone();
    let path = format!("{}/{}", url.path().trim_end_matches('/'), topic);
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

fn notification_text(data: &Value) -> &'static str {
    match data.get("type").and_then(Value::as_str) {
        Some("comment.new") => "New comment",
        _ => "New message",
    }
}

fn is_unregistered(body: &str) -> bool {
    body.contains("UNREGISTERED")
        || body.contains("registration token is not a valid")
        || body.contains("Requested entity was not found")
}

fn truncate(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}
