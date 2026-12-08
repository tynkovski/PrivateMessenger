//! Environment-backed configuration.

use ipnet::IpNet;
use std::path::PathBuf;

/// Active push delivery backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PushProvider {
    #[default]
    None,
    Fcm,
    Ntfy,
}

impl PushProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            PushProvider::None => "none",
            PushProvider::Fcm => "fcm",
            PushProvider::Ntfy => "ntfy",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "disabled" => Some(PushProvider::None),
            "fcm" => Some(PushProvider::Fcm),
            "ntfy" => Some(PushProvider::Ntfy),
            _ => None,
        }
    }
}

/// Runtime configuration, read from the environment (see plan §12).
#[derive(Debug, Clone)]
pub struct Settings {
    pub secret_key: String,
    pub database_url: String,
    pub upload_dir: PathBuf,
    pub cert_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub grpc_port: u16,
    pub tls: bool,
    pub trusted_proxies: Vec<IpNet>,
    pub max_upload_bytes: i64,
    pub max_avatar_bytes: usize,
    pub max_attachments: usize,
    pub max_request_bytes: usize,
    pub max_message_bytes: usize,
    pub max_bulk_messages: usize,
    pub access_ttl: i64,
    pub refresh_ttl: i64,
    pub turn_urls: Vec<String>,
    pub turn_secret: Option<String>,
    pub turn_ttl: i64,
    pub docs_user: Option<String>,
    pub docs_password: Option<String>,
    pub admin_usernames: Vec<String>,
    pub default_admin_username: Option<String>,
    pub default_admin_password: Option<String>,
    pub bootstrap_force_promote: bool,
    pub db_max_connections: u32,
    pub max_group_members: i64,
    pub max_storage_bytes_per_user: i64,
    pub rate_upload_per_hour: u32,
    pub ws_channel_capacity: usize,
    pub ws_max_connections_per_user: usize,
    pub ws_max_connections_total: usize,
    pub ws_idle_timeout_secs: u64,
    pub http_timeout_secs: u64,
    pub rate_ip_per_min: u32,
    pub rate_auth_per_5min: u32,
    pub rate_auth_account_per_5min: u32,
    pub rate_write_per_min: u32,
    pub rate_bundle_per_hour: u32,
    pub rate_e2ee_per_min: u32,
    pub rate_ws_frames_per_min: u32,
    pub rate_chat_create_per_hour: u32,
    pub rate_avatar_per_hour: u32,
    pub rate_sealed_per_min: u32,
    pub max_sealed_pending_per_device: i64,
    pub sealed_sender_enabled: bool,
    pub sealed_sender_cert_ttl_secs: i64,
    pub sealed_server_cert_ttl_secs: i64,
    pub sealed_message_retention_secs: i64,
    pub deleted_message_retention_secs: i64,
    pub ws_ticket_ttl: i64,
    pub push_provider: PushProvider,
    pub fcm_project_id: Option<String>,
    pub fcm_service_account_file: Option<PathBuf>,
    pub fcm_service_account_json: Option<String>,
    pub fcm_endpoint: String,
    pub ntfy_url: Option<String>,
    pub ntfy_token: Option<String>,
    pub ntfy_priority: i64,
    pub ntfy_tags: Vec<String>,
    pub push_fallback_notification: bool,
    pub push_android_channel_id: Option<String>,
    pub push_ttl_secs: i64,
    pub push_max_recipients: i64,
    pub push_max_concurrency: usize,
    pub rate_push_token_per_min: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            secret_key: "dev-secret-change-me".to_string(),
            database_url: "sqlite://data/messenger.db".to_string(),
            upload_dir: PathBuf::from("data/uploads"),
            cert_dir: PathBuf::from("data/certs"),
            host: "0.0.0.0".to_string(),
            port: 30300,
            grpc_port: 30301,
            tls: false,
            trusted_proxies: Vec::new(),
            max_upload_bytes: 50_331_648,
            max_avatar_bytes: 5_242_880,
            max_attachments: 10,
            max_request_bytes: 51_380_224,
            max_message_bytes: 262_144,
            max_bulk_messages: 10,
            access_ttl: 3_600,
            refresh_ttl: 2_592_000,
            turn_urls: Vec::new(),
            turn_secret: None,
            turn_ttl: 3_600,
            docs_user: None,
            docs_password: None,
            admin_usernames: Vec::new(),
            default_admin_username: None,
            default_admin_password: None,
            bootstrap_force_promote: false,
            db_max_connections: 10,
            max_group_members: 500,
            max_storage_bytes_per_user: 1_073_741_824,
            rate_upload_per_hour: 60,
            ws_channel_capacity: 256,
            ws_max_connections_per_user: 8,
            ws_max_connections_total: 10_000,
            ws_idle_timeout_secs: 120,
            http_timeout_secs: 30,
            rate_ip_per_min: 600,
            rate_auth_per_5min: 20,
            rate_auth_account_per_5min: 20,
            rate_write_per_min: 120,
            rate_bundle_per_hour: 30,
            rate_e2ee_per_min: 120,
            rate_ws_frames_per_min: 240,
            rate_chat_create_per_hour: 30,
            rate_avatar_per_hour: 10,
            rate_sealed_per_min: 120,
            max_sealed_pending_per_device: 10_000,
            sealed_sender_enabled: true,
            sealed_sender_cert_ttl_secs: 86_400,
            sealed_server_cert_ttl_secs: 31_536_000,
            sealed_message_retention_secs: 604_800,
            deleted_message_retention_secs: 2_592_000,
            ws_ticket_ttl: 60,
            push_provider: PushProvider::None,
            fcm_project_id: None,
            fcm_service_account_file: None,
            fcm_service_account_json: None,
            fcm_endpoint: "https://fcm.googleapis.com".to_string(),
            ntfy_url: None,
            ntfy_token: None,
            ntfy_priority: 3,
            ntfy_tags: Vec::new(),
            push_fallback_notification: false,
            push_android_channel_id: None,
            push_ttl_secs: 3_600,
            push_max_recipients: 500,
            push_max_concurrency: 8,
            rate_push_token_per_min: 60,
        }
    }
}

impl Settings {
    #[allow(clippy::field_reassign_with_default)]
    pub fn from_env() -> Result<Self, String> {
        let mut settings = Self::default();
        settings.secret_key = required("SECRET_KEY")?;
        if settings.secret_key.len() < 32 {
            return Err("SECRET_KEY must be at least 32 bytes long".to_string());
        }
        if let Some(value) = optional("DATABASE_URL") {
            settings.database_url = value;
        }
        if let Some(value) = optional("UPLOAD_DIR") {
            settings.upload_dir = PathBuf::from(value);
        }
        if let Some(value) = optional("CERT_DIR") {
            settings.cert_dir = PathBuf::from(value);
        }
        if let Some(value) = optional("HOST") {
            settings.host = value;
        }
        settings.port = parse_number("PORT", settings.port)?;
        settings.grpc_port = parse_number("GRPC_PORT", settings.grpc_port)?;
        settings.tls = parse_bool("TLS", settings.tls)?;
        for proxy in split_list("TRUSTED_PROXIES") {
            let net: IpNet = proxy
                .parse()
                .map_err(|_| format!("TRUSTED_PROXIES contains an invalid CIDR: {proxy}"))?;
            settings.trusted_proxies.push(net);
        }
        settings.max_upload_bytes = parse_number("MAX_UPLOAD_BYTES", settings.max_upload_bytes)?;
        settings.max_avatar_bytes = parse_number("MAX_AVATAR_BYTES", settings.max_avatar_bytes)?;
        settings.max_attachments =
            parse_number("MAX_ATTACHMENTS_PER_MESSAGE", settings.max_attachments)?;
        settings.max_request_bytes = parse_number(
            "MAX_REQUEST_BYTES",
            (settings.max_upload_bytes + 1_048_576) as usize,
        )?;
        settings.max_message_bytes = parse_number("MAX_MESSAGE_BYTES", settings.max_message_bytes)?;
        settings.max_bulk_messages = parse_number("MAX_BULK_MESSAGES", settings.max_bulk_messages)?;
        settings.access_ttl = parse_number("ACCESS_TOKEN_TTL_SECONDS", settings.access_ttl)?;
        settings.refresh_ttl = parse_number("REFRESH_TOKEN_TTL_SECONDS", settings.refresh_ttl)?;
        settings.turn_urls = split_list("TURN_URLS");
        settings.turn_secret = optional("TURN_SECRET");
        settings.turn_ttl = parse_number("TURN_TTL_SECONDS", settings.turn_ttl)?;
        settings.docs_user = optional("DOCS_USER");
        settings.docs_password = optional("DOCS_PASSWORD");
        settings.admin_usernames = split_list("ADMIN_USERNAMES")
            .into_iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        settings.default_admin_username = optional("DEFAULT_ADMIN_USERNAME");
        settings.default_admin_password = optional("DEFAULT_ADMIN_PASSWORD");
        settings.bootstrap_force_promote =
            parse_bool("BOOTSTRAP_FORCE_PROMOTE", settings.bootstrap_force_promote)?;
        settings.db_max_connections =
            parse_number("DB_MAX_CONNECTIONS", settings.db_max_connections)?;
        settings.max_group_members = parse_number("MAX_GROUP_MEMBERS", settings.max_group_members)?;
        settings.max_storage_bytes_per_user = parse_number(
            "MAX_STORAGE_BYTES_PER_USER",
            settings.max_storage_bytes_per_user,
        )?;
        settings.rate_upload_per_hour =
            parse_number("RATE_LIMIT_UPLOAD_PER_HOUR", settings.rate_upload_per_hour)?;
        settings.ws_channel_capacity =
            parse_number("WS_CHANNEL_CAPACITY", settings.ws_channel_capacity)?;
        settings.ws_max_connections_per_user = parse_number(
            "WS_MAX_CONNECTIONS_PER_USER",
            settings.ws_max_connections_per_user,
        )?;
        settings.ws_max_connections_total = parse_number(
            "WS_MAX_CONNECTIONS_TOTAL",
            settings.ws_max_connections_total,
        )?;
        settings.ws_idle_timeout_secs =
            parse_number("WS_IDLE_TIMEOUT_SECONDS", settings.ws_idle_timeout_secs)?;
        settings.http_timeout_secs =
            parse_number("HTTP_TIMEOUT_SECONDS", settings.http_timeout_secs)?;
        settings.rate_ip_per_min = parse_number("RATE_LIMIT_IP_PER_MIN", settings.rate_ip_per_min)?;
        settings.rate_auth_per_5min =
            parse_number("RATE_LIMIT_AUTH_PER_5MIN", settings.rate_auth_per_5min)?;
        settings.rate_auth_account_per_5min = parse_number(
            "RATE_LIMIT_AUTH_ACCOUNT_PER_5MIN",
            settings.rate_auth_account_per_5min,
        )?;
        settings.rate_write_per_min =
            parse_number("RATE_LIMIT_WRITE_PER_MIN", settings.rate_write_per_min)?;
        settings.rate_bundle_per_hour =
            parse_number("RATE_LIMIT_BUNDLE_PER_HOUR", settings.rate_bundle_per_hour)?;
        settings.rate_e2ee_per_min =
            parse_number("RATE_LIMIT_E2EE_PER_MIN", settings.rate_e2ee_per_min)?;
        settings.rate_ws_frames_per_min = parse_number(
            "RATE_LIMIT_WS_FRAMES_PER_MIN",
            settings.rate_ws_frames_per_min,
        )?;
        settings.rate_chat_create_per_hour = parse_number(
            "RATE_LIMIT_CHAT_CREATE_PER_HOUR",
            settings.rate_chat_create_per_hour,
        )?;
        settings.rate_avatar_per_hour =
            parse_number("RATE_LIMIT_AVATAR_PER_HOUR", settings.rate_avatar_per_hour)?;
        settings.rate_sealed_per_min =
            parse_number("RATE_LIMIT_SEALED_PER_MIN", settings.rate_sealed_per_min)?;
        settings.sealed_sender_enabled =
            parse_bool("SEALED_SENDER_ENABLED", settings.sealed_sender_enabled)?;
        settings.max_sealed_pending_per_device = parse_number(
            "MAX_SEALED_PENDING_PER_DEVICE",
            settings.max_sealed_pending_per_device,
        )?;
        settings.sealed_sender_cert_ttl_secs = parse_number(
            "SEALED_SENDER_CERT_TTL_SECONDS",
            settings.sealed_sender_cert_ttl_secs,
        )?;
        settings.sealed_server_cert_ttl_secs = parse_number(
            "SEALED_SERVER_CERT_TTL_SECONDS",
            settings.sealed_server_cert_ttl_secs,
        )?;
        settings.sealed_message_retention_secs = parse_number(
            "SEALED_MESSAGE_RETENTION_SECONDS",
            settings.sealed_message_retention_secs,
        )?;
        settings.deleted_message_retention_secs = parse_number(
            "DELETED_MESSAGE_RETENTION_SECONDS",
            settings.deleted_message_retention_secs,
        )?;
        settings.ws_ticket_ttl = parse_number("WS_TICKET_TTL_SECONDS", settings.ws_ticket_ttl)?;
        // Push is opt-in: an unset or empty `PUSH_PROVIDER` always means
        // `none`. FCM/ntfy must be selected explicitly. The old `PUSH_ENABLED`
        // flag is deliberately ignored so it cannot enable FCM by accident.
        settings.push_provider = match optional("PUSH_PROVIDER") {
            Some(value) => PushProvider::parse(&value).ok_or_else(|| {
                format!("PUSH_PROVIDER must be one of: none, fcm, ntfy (got {value})")
            })?,
            None => {
                if optional("PUSH_ENABLED").is_some() {
                    tracing::warn!("PUSH_ENABLED is ignored; set PUSH_PROVIDER=fcm to enable FCM");
                }
                PushProvider::None
            }
        };
        settings.fcm_project_id = optional("FCM_PROJECT_ID");
        settings.fcm_service_account_file = optional("FCM_SERVICE_ACCOUNT_FILE").map(PathBuf::from);
        settings.fcm_service_account_json = optional("FCM_SERVICE_ACCOUNT_JSON");
        if let Some(value) = optional("FCM_ENDPOINT") {
            settings.fcm_endpoint = value;
        }
        settings.ntfy_url = optional("NTFY_URL");
        settings.ntfy_token = optional("NTFY_TOKEN");
        settings.ntfy_priority = parse_number("NTFY_PRIORITY", settings.ntfy_priority)?;
        let ntfy_tags = split_list("NTFY_TAGS");
        if !ntfy_tags.is_empty() {
            settings.ntfy_tags = ntfy_tags;
        }
        settings.push_fallback_notification = parse_bool(
            "PUSH_FALLBACK_NOTIFICATION",
            settings.push_fallback_notification,
        )?;
        settings.push_android_channel_id = optional("PUSH_ANDROID_CHANNEL_ID");
        settings.push_ttl_secs = parse_number("PUSH_TTL_SECONDS", settings.push_ttl_secs)?;
        settings.push_max_recipients =
            parse_number("PUSH_MAX_RECIPIENTS", settings.push_max_recipients)?;
        settings.push_max_concurrency =
            parse_number("PUSH_MAX_CONCURRENCY", settings.push_max_concurrency)?;
        settings.rate_push_token_per_min = parse_number(
            "RATE_LIMIT_PUSH_TOKEN_PER_MIN",
            settings.rate_push_token_per_min,
        )?;
        Ok(settings)
    }
}

fn optional(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn required(name: &str) -> Result<String, String> {
    optional(name).ok_or_else(|| format!("{name} must be set"))
}

fn parse_number<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    match optional(name) {
        Some(value) => value
            .parse()
            .map_err(|_| format!("{name} must be a valid number")),
        None => Ok(default),
    }
}

fn parse_bool(name: &str, default: bool) -> Result<bool, String> {
    match optional(name).map(|value| value.to_ascii_lowercase()) {
        None => Ok(default),
        Some(value) => match value.as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(format!("{name} must be a boolean (true/false)")),
        },
    }
}

fn split_list(name: &str) -> Vec<String> {
    optional(name)
        .map(|value| {
            value
                .split(',')
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_provider_defaults_to_none() {
        assert_eq!(Settings::default().push_provider, PushProvider::None);
        assert_eq!(PushProvider::default(), PushProvider::None);
        assert_eq!(PushProvider::parse("none"), Some(PushProvider::None));
        assert_eq!(PushProvider::parse("fcm"), Some(PushProvider::Fcm));
        assert_eq!(PushProvider::parse("ntfy"), Some(PushProvider::Ntfy));
    }
}
