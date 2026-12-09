//! Native notification channel implementations, receipt validation, and Apprise URL bridge.

use crate::toast;
use chrono::{Local, Utc};
use lettre::message::{header::ContentType, Mailbox};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::{redirect::Policy, Client, Method, Response, Url};
use river3_core::alerts::{Notice, NoticeKind, NoticeLevel};
use river3_ipc::{ChannelDelivery, NotifyAuditRecord};
use river3_storage::config::{BarkConfig, NtfyConfig, PushConfig, SmtpConfig, TelegramConfig};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const SMTP_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_RESPONSE_BYTES: usize = 262_144;
const USER_AGENT: &str = "ecoflow-ups-monitor/3.0";

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Structured per-channel delivery outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryOutcome {
    Ok,
    FailedRetryable,
    FailedTerminal,
    AmbiguousTimeout,
}

/// Result of attempting delivery on a single notification channel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelResult {
    pub channel: String,
    pub outcome: DeliveryOutcome,
    pub detail: String,
}

impl ChannelResult {
    pub fn ok(channel: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            outcome: DeliveryOutcome::Ok,
            detail: detail.into(),
        }
    }

    pub fn retryable(channel: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            outcome: DeliveryOutcome::FailedRetryable,
            detail: detail.into(),
        }
    }

    pub fn terminal(channel: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            outcome: DeliveryOutcome::FailedTerminal,
            detail: detail.into(),
        }
    }

    pub fn timeout(channel: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            outcome: DeliveryOutcome::AmbiguousTimeout,
            detail: detail.into(),
        }
    }

    pub fn is_ok(&self) -> bool {
        self.outcome == DeliveryOutcome::Ok
    }

    /// Returns `true` only when the failure is safe to retry (`FailedRetryable`).
    ///
    /// `Ok`, `FailedTerminal`, and `AmbiguousTimeout` are not retried to prevent
    /// duplicate notifications when delivery may already have succeeded.
    pub fn should_retry(&self) -> bool {
        self.outcome == DeliveryOutcome::FailedRetryable
    }

    pub fn to_ipc(&self) -> ChannelDelivery {
        let status = match self.outcome {
            DeliveryOutcome::Ok => "ok",
            DeliveryOutcome::FailedRetryable => "failed_retryable",
            DeliveryOutcome::FailedTerminal => "failed_terminal",
            DeliveryOutcome::AmbiguousTimeout => "ambiguous_timeout",
        };
        ChannelDelivery {
            channel: self.channel.clone(),
            status: status.to_string(),
            detail: self.detail.clone(),
        }
    }
}

/// Abstraction over channel delivery for testing `NotificationDispatcher` without network I/O.
pub trait DeliveryBackend: Send + Sync {
    fn send_channel<'a>(
        &'a self,
        cfg: &'a PushConfig,
        channel: &'a str,
        notice: &'a Notice,
    ) -> BoxFuture<'a, ChannelResult>;
}

/// Default production channel sender backed by pooled `reqwest::Client` and `lettre`.
#[derive(Clone, Debug)]
pub struct HttpChannelSender {
    client: Client,
}

pub type ChannelSender = HttpChannelSender;

impl Default for HttpChannelSender {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpChannelSender {
    pub fn try_new() -> Result<Self, String> {
        let client = Client::builder()
            .timeout(HTTP_TIMEOUT)
            .redirect(Policy::none())
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| format!("failed to initialize HTTP client: {err}"))?;
        Ok(Self { client })
    }

    pub fn new() -> Self {
        Self::try_new().unwrap_or_else(|_| Client::new().into())
    }

    pub async fn send_one(
        &self,
        cfg: &PushConfig,
        channel: &str,
        notice: &Notice,
    ) -> ChannelResult {
        let norm = channel.trim().to_ascii_lowercase();
        let ch = norm.as_str();
        match ch {
            "console" => {
                tracing::info!(
                    kind = notice_kind_str(notice.kind),
                    scope = %notice.scope,
                    "【{}】\n{}",
                    notice.title,
                    notice.body
                );
                ChannelResult::ok("console", "ok")
            }
            "windows_toast" => self.send_windows_toast(notice).await,
            "wecom" => self.send_wecom(cfg, notice).await,
            "dingtalk" => self.send_dingtalk(cfg, notice).await,
            "feishu" => self.send_feishu(cfg, notice).await,
            "serverchan" => self.send_serverchan(cfg, notice).await,
            "pushplus" => self.send_pushplus(cfg, notice).await,
            "bark" => self.send_bark(&cfg.bark, notice, "bark").await,
            "ntfy" => self.send_ntfy(&cfg.ntfy, notice, "ntfy").await,
            "telegram" => self.send_telegram(&cfg.telegram, notice, "telegram").await,
            "webhook" => {
                self.send_webhook(
                    cfg.webhook.url.trim(),
                    &cfg.webhook.method,
                    notice,
                    "webhook",
                    "push.webhook.url",
                )
                .await
            }
            "smtp" => self.send_smtp(&cfg.smtp, notice).await,
            "apprise" => self.send_apprise(cfg, notice).await,
            other => ChannelResult::terminal(other, format!("unknown channel {other}")),
        }
    }

    async fn send_windows_toast(&self, notice: &Notice) -> ChannelResult {
        let title = notice.title.clone();
        let body = notice.body.clone();
        match tokio::task::spawn_blocking(move || toast::show_windows_toast(&title, &body)).await {
            Ok(Ok(())) => ChannelResult::ok("windows_toast", "ok"),
            Ok(Err(err)) => ChannelResult::terminal("windows_toast", err),
            Err(err) => ChannelResult::terminal(
                "windows_toast",
                format!("Windows Toast task failed: {err}"),
            ),
        }
    }

    async fn send_wecom(&self, cfg: &PushConfig, notice: &Notice) -> ChannelResult {
        let hook = cfg.wecom.webhook.trim();
        if hook.is_empty() {
            return ChannelResult::terminal("wecom", "push.wecom.webhook is not configured");
        }
        let payload = json!({
            "msgtype": "text",
            "text": { "content": format!("{}\n{}", notice.title, notice.body) }
        });
        self.post_json_and_validate("wecom", "wecom", hook, &payload, None)
            .await
    }

    async fn send_dingtalk(&self, cfg: &PushConfig, notice: &Notice) -> ChannelResult {
        let hook = cfg.dingtalk.webhook.trim();
        if hook.is_empty() {
            return ChannelResult::terminal("dingtalk", "push.dingtalk.webhook is not configured");
        }
        let keyword = cfg.dingtalk.keyword.trim();
        let raw_text = if keyword.is_empty() {
            format!("{}\n{}", notice.title, notice.body)
        } else {
            format!("{keyword} {}\n{}", notice.title, notice.body)
        };
        let text = raw_text.trim();
        let payload = json!({
            "msgtype": "text",
            "text": { "content": text }
        });
        self.post_json_and_validate("dingtalk", "dingtalk", hook, &payload, None)
            .await
    }

    async fn send_feishu(&self, cfg: &PushConfig, notice: &Notice) -> ChannelResult {
        let hook = cfg.feishu.webhook.trim();
        if hook.is_empty() {
            return ChannelResult::terminal("feishu", "push.feishu.webhook is not configured");
        }
        let payload = json!({
            "msg_type": "text",
            "content": { "text": format!("{}\n{}", notice.title, notice.body) }
        });
        self.post_json_and_validate("feishu", "feishu", hook, &payload, None)
            .await
    }

    async fn send_serverchan(&self, cfg: &PushConfig, notice: &Notice) -> ChannelResult {
        let key = cfg.serverchan.sendkey.trim();
        if key.is_empty() {
            return ChannelResult::terminal(
                "serverchan",
                "push.serverchan.sendkey is not configured",
            );
        }
        let url = format!("https://sctapi.ftqq.com/{key}.send");
        let fields = [
            ("title", notice.title.as_str()),
            ("desp", notice.body.as_str()),
        ];
        self.post_form_and_validate("serverchan", "serverchan", &url, &fields)
            .await
    }

    async fn send_pushplus(&self, cfg: &PushConfig, notice: &Notice) -> ChannelResult {
        let token = cfg.pushplus.token.trim();
        if token.is_empty() {
            return ChannelResult::terminal("pushplus", "push.pushplus.token is not configured");
        }
        let payload = json!({
            "token": token,
            "title": notice.title,
            "content": notice.body,
            "template": "txt"
        });
        self.post_json_and_validate(
            "pushplus",
            "pushplus",
            "https://www.pushplus.plus/send",
            &payload,
            None,
        )
        .await
    }

    async fn send_bark(
        &self,
        bark: &BarkConfig,
        notice: &Notice,
        channel_name: &str,
    ) -> ChannelResult {
        let key = bark.key.trim();
        if key.is_empty() {
            return ChannelResult::terminal(channel_name, "push.bark.key is not configured");
        }
        let server_raw = bark.server.trim().trim_end_matches('/');
        let server = if server_raw.is_empty() {
            "https://api.day.app"
        } else {
            server_raw
        };
        let url = format!("{server}/{key}");
        let payload = json!({
            "title": notice.title,
            "body": notice.body,
            "sound": bark.sound,
            "level": bark.level,
            "group": "睿3监控"
        });
        self.post_json_and_validate(channel_name, "bark", &url, &payload, None)
            .await
    }

    async fn send_ntfy(
        &self,
        ntfy: &NtfyConfig,
        notice: &Notice,
        channel_name: &str,
    ) -> ChannelResult {
        let topic = ntfy.topic.trim();
        if topic.is_empty() {
            return ChannelResult::terminal(channel_name, "push.ntfy.topic is not configured");
        }
        let server_raw = ntfy.server.trim().trim_end_matches('/');
        let server = if server_raw.is_empty() {
            "https://ntfy.sh"
        } else {
            server_raw
        };
        let token = ntfy.token.trim();
        let auth = if token.is_empty() {
            None
        } else {
            Some(format!("Bearer {token}"))
        };
        let payload = json!({
            "topic": topic,
            "title": notice.title,
            "message": notice.body,
            "priority": ntfy.priority,
            "tags": ["electric_plug"]
        });
        self.post_json_and_validate(channel_name, "ntfy", server, &payload, auth.as_deref())
            .await
    }

    async fn send_telegram(
        &self,
        tg: &TelegramConfig,
        notice: &Notice,
        channel_name: &str,
    ) -> ChannelResult {
        let token = tg.bot_token.trim();
        let chat_id = tg.chat_id.trim();
        if token.is_empty() || chat_id.is_empty() {
            return ChannelResult::terminal(channel_name, "push.telegram is not configured");
        }
        let url = format!("https://api.telegram.org/bot{token}/sendMessage");
        let payload = json!({
            "chat_id": chat_id,
            "text": format!("{}\n{}", notice.title, notice.body)
        });
        self.post_json_and_validate(channel_name, "telegram", &url, &payload, None)
            .await
    }

    async fn send_webhook(
        &self,
        url: &str,
        method_str: &str,
        notice: &Notice,
        channel_name: &str,
        cfg_key: &str,
    ) -> ChannelResult {
        if url.is_empty() {
            return ChannelResult::terminal(channel_name, format!("{cfg_key} is not configured"));
        }
        let method = match method_str.trim().to_ascii_uppercase().as_str() {
            "" | "POST" => Method::POST,
            "PUT" => Method::PUT,
            other => {
                return ChannelResult::terminal(
                    channel_name,
                    format!("REJECTED: unsupported webhook method {other}"),
                );
            }
        };
        let payload = json!({
            "source": "ecoflow-river3-monitor",
            "kind": notice_kind_str(notice.kind),
            "title": notice.title,
            "text": notice.body
        });
        self.send_json_and_validate(channel_name, "webhook", method, url, &payload, None)
            .await
    }

    async fn send_smtp(&self, smtp: &SmtpConfig, notice: &Notice) -> ChannelResult {
        let host = smtp.host.trim();
        if host.is_empty() {
            return ChannelResult::terminal("smtp", "push.smtp.host is not configured");
        }

        let normalized_to = smtp.to.replace(['；', '，', ';'], ",");
        let raw_recipients: Vec<&str> = normalized_to
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if raw_recipients.is_empty() {
            return ChannelResult::terminal("smtp", "push.smtp.to is not configured");
        }

        let mut recipients = Vec::with_capacity(raw_recipients.len());
        for raw in raw_recipients {
            match raw.parse::<Mailbox>() {
                Ok(mb) => recipients.push(mb),
                Err(_) => {
                    return ChannelResult::terminal(
                        "smtp",
                        "REJECTED: invalid SMTP recipient address",
                    );
                }
            }
        }

        let username = smtp.username.trim();
        let sender_raw = if smtp.from.trim().is_empty() {
            username
        } else {
            smtp.from.trim()
        };
        if sender_raw.is_empty() {
            return ChannelResult::terminal("smtp", "push.smtp.from is not configured");
        }
        let sender_mailbox = match sender_raw.parse::<Mailbox>() {
            Ok(mb) => mb,
            Err(_) => {
                return ChannelResult::terminal("smtp", "REJECTED: invalid SMTP sender address");
            }
        };

        let security = smtp.security.trim().to_ascii_lowercase();
        let tls = match security.as_str() {
            "" | "ssl" => match TlsParameters::new(host.to_string()) {
                Ok(params) => Tls::Wrapper(params),
                Err(_) => {
                    return ChannelResult::terminal(
                        "smtp",
                        "REJECTED: failed to initialize SMTP TLS parameters",
                    );
                }
            },
            "starttls" => match TlsParameters::new(host.to_string()) {
                Ok(params) => Tls::Required(params),
                Err(_) => {
                    return ChannelResult::terminal(
                        "smtp",
                        "REJECTED: failed to initialize SMTP STARTTLS parameters",
                    );
                }
            },
            "none" => Tls::None,
            other => {
                return ChannelResult::terminal(
                    "smtp",
                    format!("REJECTED: unsupported SMTP security mode {other}"),
                );
            }
        };

        let port = if smtp.port == 0 { 465 } else { smtp.port };
        let mut transport_builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
            .port(port)
            .tls(tls)
            .timeout(Some(SMTP_TIMEOUT));

        if !username.is_empty() {
            transport_builder = transport_builder.credentials(Credentials::new(
                username.to_string(),
                smtp.password.clone(),
            ));
        }

        let mailer = transport_builder.build::<Tokio1Executor>();

        let mut msg_builder = Message::builder()
            .from(sender_mailbox)
            .subject(format!("{}{}", smtp.subject_prefix, notice.title));
        for rcpt in recipients {
            msg_builder = msg_builder.to(rcpt);
        }
        let email = match msg_builder
            .header(ContentType::TEXT_PLAIN)
            .body(notice.body.clone())
        {
            Ok(msg) => msg,
            Err(_) => {
                return ChannelResult::terminal("smtp", "REJECTED: failed to build email message");
            }
        };

        match mailer.send(email).await {
            Ok(_) => ChannelResult::ok("smtp", "ACCEPTED: SMTP accepted"),
            Err(err) => classify_smtp_error(&err),
        }
    }

    async fn send_apprise(&self, cfg: &PushConfig, notice: &Notice) -> ChannelResult {
        let urls: Vec<&str> = cfg
            .apprise
            .urls
            .iter()
            .map(|u| u.trim())
            .filter(|u| !u.is_empty())
            .collect();
        if urls.is_empty() {
            return ChannelResult::terminal("apprise", "push.apprise.urls is not configured");
        }

        let mut ok_count = 0usize;
        let mut retryable_detail: Option<String> = None;
        let mut timeout_detail: Option<String> = None;
        let mut terminal_detail: Option<String> = None;

        for raw_url in &urls {
            let res = self.dispatch_apprise_url(raw_url, notice).await;
            match res.outcome {
                DeliveryOutcome::Ok => ok_count += 1,
                DeliveryOutcome::FailedRetryable => {
                    if retryable_detail.is_none() {
                        retryable_detail = Some(res.detail);
                    }
                }
                DeliveryOutcome::AmbiguousTimeout => {
                    if timeout_detail.is_none() {
                        timeout_detail = Some(res.detail);
                    }
                }
                DeliveryOutcome::FailedTerminal => {
                    if terminal_detail.is_none() {
                        terminal_detail = Some(res.detail);
                    }
                }
            }
        }

        let total = urls.len();
        if ok_count == total {
            ChannelResult::ok(
                "apprise",
                format!("ACCEPTED: {ok_count}/{total} apprise target(s) accepted"),
            )
        } else if ok_count > 0 {
            ChannelResult::ok(
                "apprise",
                format!("ACCEPTED: partial ({ok_count}/{total} apprise targets accepted)"),
            )
        } else if let Some(detail) = retryable_detail {
            ChannelResult::retryable("apprise", detail)
        } else if let Some(detail) = timeout_detail {
            ChannelResult::timeout("apprise", detail)
        } else {
            ChannelResult::terminal(
                "apprise",
                terminal_detail.unwrap_or_else(|| "REJECTED: apprise delivery failed".into()),
            )
        }
    }

    async fn dispatch_apprise_url(&self, raw_url: &str, notice: &Notice) -> ChannelResult {
        let sanitized = sanitize_url_scheme(raw_url);
        let Some((scheme_raw, rest)) = raw_url.split_once("://") else {
            tracing::warn!(target_scheme = %sanitized, "invalid apprise URL without scheme");
            return ChannelResult::terminal(
                "apprise",
                format!("REJECTED: invalid apprise URL {sanitized}"),
            );
        };
        let scheme = scheme_raw.trim().to_ascii_lowercase();

        match scheme.as_str() {
            "http" | "https" => {
                self.send_webhook(raw_url, "POST", notice, "apprise", "push.apprise.urls")
                    .await
            }
            "json" | "jsons" => {
                let mapped_scheme = if scheme == "jsons" { "https" } else { "http" };
                let target_url = format!("{mapped_scheme}://{rest}");
                self.send_webhook(&target_url, "POST", notice, "apprise", "push.apprise.urls")
                    .await
            }
            "ntfy" | "ntfys" => {
                let Some(cfg) = parse_apprise_ntfy(raw_url, scheme == "ntfys") else {
                    tracing::warn!(target_scheme = %sanitized, "invalid apprise ntfy URL");
                    return ChannelResult::terminal(
                        "apprise",
                        format!("REJECTED: invalid apprise URL {sanitized}"),
                    );
                };
                self.send_ntfy(&cfg, notice, "apprise").await
            }
            "bark" | "barks" => {
                let Some(cfg) = parse_apprise_bark(raw_url, scheme == "barks") else {
                    tracing::warn!(target_scheme = %sanitized, "invalid apprise bark URL");
                    return ChannelResult::terminal(
                        "apprise",
                        format!("REJECTED: invalid apprise URL {sanitized}"),
                    );
                };
                self.send_bark(&cfg, notice, "apprise").await
            }
            "tgram" => {
                let Some(cfg) = parse_apprise_tgram(rest) else {
                    tracing::warn!(target_scheme = %sanitized, "invalid apprise tgram URL");
                    return ChannelResult::terminal(
                        "apprise",
                        format!("REJECTED: invalid apprise URL {sanitized}"),
                    );
                };
                self.send_telegram(&cfg, notice, "apprise").await
            }
            _ => {
                tracing::warn!(target_scheme = %sanitized, "unsupported apprise URL scheme");
                ChannelResult::terminal(
                    "apprise",
                    format!("REJECTED: unsupported apprise scheme {sanitized}"),
                )
            }
        }
    }

    async fn post_json_and_validate(
        &self,
        channel_name: &str,
        validator_channel: &str,
        url: &str,
        payload: &Value,
        auth_header: Option<&str>,
    ) -> ChannelResult {
        self.send_json_and_validate(
            channel_name,
            validator_channel,
            Method::POST,
            url,
            payload,
            auth_header,
        )
        .await
    }

    async fn send_json_and_validate(
        &self,
        channel_name: &str,
        validator_channel: &str,
        method: Method,
        url: &str,
        payload: &Value,
        auth_header: Option<&str>,
    ) -> ChannelResult {
        let mut req = self
            .client
            .request(method, url)
            .header(CONTENT_TYPE, "application/json; charset=utf-8")
            .json(payload);
        if let Some(auth) = auth_header {
            req = req.header(AUTHORIZATION, auth);
        }
        self.execute_and_validate(channel_name, validator_channel, req.send().await)
            .await
    }

    async fn post_form_and_validate(
        &self,
        channel_name: &str,
        validator_channel: &str,
        url: &str,
        fields: &[(&str, &str)],
    ) -> ChannelResult {
        let resp = self.client.post(url).form(fields).send().await;
        self.execute_and_validate(channel_name, validator_channel, resp)
            .await
    }

    async fn execute_and_validate(
        &self,
        channel_name: &str,
        validator_channel: &str,
        response: Result<Response, reqwest::Error>,
    ) -> ChannelResult {
        let resp = match response {
            Ok(r) => r,
            Err(err) => {
                let (outcome, detail) = classify_reqwest_error(&err);
                return ChannelResult {
                    channel: channel_name.to_string(),
                    outcome,
                    detail,
                };
            }
        };

        let status = resp.status();
        if !status.is_success() {
            let (outcome, detail) = classify_http_status(status.as_u16());
            return ChannelResult {
                channel: channel_name.to_string(),
                outcome,
                detail,
            };
        }

        match read_capped_body(resp).await {
            Ok(body) => {
                let (outcome, detail) = validate_receipt(validator_channel, &body);
                ChannelResult {
                    channel: channel_name.to_string(),
                    outcome,
                    detail,
                }
            }
            Err((outcome, detail)) => ChannelResult {
                channel: channel_name.to_string(),
                outcome,
                detail,
            },
        }
    }
}

impl From<Client> for HttpChannelSender {
    fn from(client: Client) -> Self {
        Self { client }
    }
}

impl DeliveryBackend for HttpChannelSender {
    fn send_channel<'a>(
        &'a self,
        cfg: &'a PushConfig,
        channel: &'a str,
        notice: &'a Notice,
    ) -> BoxFuture<'a, ChannelResult> {
        Box::pin(self.send_one(cfg, channel, notice))
    }
}

/// Classifies an HTTP non-2xx status code into `FailedRetryable` (429 / 5xx) or `FailedTerminal`.
pub fn classify_http_status(status: u16) -> (DeliveryOutcome, String) {
    if status == 429 || (500..600).contains(&status) {
        (
            DeliveryOutcome::FailedRetryable,
            format!("REJECTED: HTTP {status}"),
        )
    } else {
        (
            DeliveryOutcome::FailedTerminal,
            format!("REJECTED: HTTP {status}"),
        )
    }
}

fn classify_reqwest_error(err: &reqwest::Error) -> (DeliveryOutcome, String) {
    if err.is_timeout() {
        return (
            DeliveryOutcome::AmbiguousTimeout,
            "UNKNOWN: HTTP request timed out (delivery unconfirmed)".to_string(),
        );
    }
    if let Some(status) = err.status() {
        return classify_http_status(status.as_u16());
    }
    if err.is_connect() {
        return (
            DeliveryOutcome::FailedRetryable,
            "RETRYABLE: HTTP connection failed".to_string(),
        );
    }
    if err.is_builder() {
        return (
            DeliveryOutcome::FailedTerminal,
            "REJECTED: invalid HTTP request URL or headers".to_string(),
        );
    }
    if err.is_request() {
        return (
            DeliveryOutcome::FailedRetryable,
            "RETRYABLE: HTTP request transport error".to_string(),
        );
    }
    if err.is_body() || err.is_decode() {
        return (
            DeliveryOutcome::AmbiguousTimeout,
            "UNKNOWN: HTTP response read error".to_string(),
        );
    }
    (
        DeliveryOutcome::FailedRetryable,
        "RETRYABLE: HTTP network error".to_string(),
    )
}

fn classify_smtp_error(err: &lettre::transport::smtp::Error) -> ChannelResult {
    if err.is_timeout() {
        return ChannelResult::timeout("smtp", "UNKNOWN: SMTP request timed out");
    }
    if err.is_transient() {
        let code = err.status().map(|c| format!(" {c}")).unwrap_or_default();
        return ChannelResult::retryable("smtp", format!("REJECTED: transient SMTP error{code}"));
    }
    if err.is_permanent() {
        let code = err.status().map(|c| format!(" {c}")).unwrap_or_default();
        return ChannelResult::terminal("smtp", format!("REJECTED: permanent SMTP error{code}"));
    }
    if err.is_tls() {
        return ChannelResult::terminal("smtp", "REJECTED: SMTP TLS error");
    }
    if err.is_client() {
        return ChannelResult::terminal("smtp", "REJECTED: SMTP client configuration error");
    }
    ChannelResult::retryable("smtp", "RETRYABLE: SMTP transport connection error")
}

async fn read_capped_body(mut resp: Response) -> Result<String, (DeliveryOutcome, String)> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| classify_reqwest_error(&e))? {
        let remaining = MAX_RESPONSE_BYTES.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        if chunk.len() > remaining {
            buf.extend_from_slice(&chunk[..remaining]);
            break;
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Validates channel HTTP response body against V2 business-level receipt rules.
pub fn validate_receipt(channel: &str, body: &str) -> (DeliveryOutcome, String) {
    let trimmed = body.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return if channel == "webhook" {
            (
                DeliveryOutcome::Ok,
                "ACCEPTED: HTTP accepted, business result unconfirmed".to_string(),
            )
        } else {
            (
                DeliveryOutcome::FailedTerminal,
                "UNKNOWN: empty response body".to_string(),
            )
        };
    }

    let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
        return (
            DeliveryOutcome::FailedTerminal,
            "UNKNOWN: response is not valid JSON".to_string(),
        );
    };
    let Some(map) = parsed.as_object() else {
        return (
            DeliveryOutcome::FailedTerminal,
            "UNKNOWN: response is not a JSON object".to_string(),
        );
    };

    let mut malformed = false;
    for key in ["ok", "success"] {
        if let Some(val) = map.get(key) {
            match val {
                Value::Bool(false) => {
                    return (
                        DeliveryOutcome::FailedTerminal,
                        format!("REJECTED: {key}=false"),
                    );
                }
                Value::Bool(true) => {}
                _ => malformed = true,
            }
        }
    }

    if let Some(err_val) = map.get("error") {
        if !is_benign_error_value(err_val) {
            return (
                DeliveryOutcome::FailedTerminal,
                "REJECTED: response contains error".to_string(),
            );
        }
    }

    for key in ["errcode", "errno", "error_code", "StatusCode"] {
        if let Some(val) = map.get(key) {
            if let Some(num) = val.as_i64() {
                if num != 0 {
                    return (
                        DeliveryOutcome::FailedTerminal,
                        format!("REJECTED: {key}={num}"),
                    );
                }
            } else {
                malformed = true;
            }
        }
    }

    if malformed {
        return (
            DeliveryOutcome::FailedTerminal,
            "UNKNOWN: malformed business result fields".to_string(),
        );
    }

    match channel {
        "webhook" => {
            if let Some(code_val) = map.get("code") {
                let Some(code) = code_val.as_i64() else {
                    return (
                        DeliveryOutcome::FailedTerminal,
                        "UNKNOWN: invalid code format".to_string(),
                    );
                };
                if code != 0 && !(200..300).contains(&code) {
                    return (
                        DeliveryOutcome::FailedTerminal,
                        format!("REJECTED: code={code}"),
                    );
                }
            }
            if map.get("status").and_then(Value::as_str).is_some_and(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "error" | "failed" | "failure" | "rejected"
                )
            }) {
                return (
                    DeliveryOutcome::FailedTerminal,
                    "REJECTED: status indicates failure".to_string(),
                );
            }
            (
                DeliveryOutcome::Ok,
                "ACCEPTED: HTTP accepted, business result unconfirmed".to_string(),
            )
        }
        "telegram" => {
            let ok = map.get("ok") == Some(&Value::Bool(true));
            let has_msg_id = map
                .get("result")
                .and_then(Value::as_object)
                .and_then(|r| r.get("message_id"))
                .and_then(Value::as_i64)
                .is_some();
            if ok && has_msg_id {
                (
                    DeliveryOutcome::Ok,
                    "ACCEPTED: remote service accepted".to_string(),
                )
            } else {
                (
                    DeliveryOutcome::FailedTerminal,
                    "UNKNOWN: missing Telegram message confirmation".to_string(),
                )
            }
        }
        "ntfy" => {
            let is_msg = map.get("event").and_then(Value::as_str) == Some("message");
            let has_id = map
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let has_topic = map
                .get("topic")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            if is_msg && has_id && has_topic {
                (
                    DeliveryOutcome::Ok,
                    "ACCEPTED: remote service accepted".to_string(),
                )
            } else {
                (
                    DeliveryOutcome::FailedTerminal,
                    "UNKNOWN: missing ntfy message confirmation".to_string(),
                )
            }
        }
        "wecom" | "dingtalk" => check_int_code(map, "errcode", 0),
        "feishu" => {
            let key = if map.contains_key("code") {
                "code"
            } else {
                "StatusCode"
            };
            check_int_code(map, key, 0)
        }
        "serverchan" => {
            if let Some(detail) = map.get("data").and_then(Value::as_object) {
                if let Some(errno_val) = detail.get("errno") {
                    let Some(errno) = errno_val.as_i64() else {
                        return (
                            DeliveryOutcome::FailedTerminal,
                            "UNKNOWN: invalid ServerChan errno format".to_string(),
                        );
                    };
                    if errno != 0 {
                        return (
                            DeliveryOutcome::FailedTerminal,
                            format!("REJECTED: errno={errno}"),
                        );
                    }
                }
            }
            check_int_code(map, "code", 0)
        }
        "pushplus" | "bark" => check_int_code(map, "code", 200),
        _ => (
            DeliveryOutcome::FailedTerminal,
            "UNKNOWN: undefined channel receipt validator".to_string(),
        ),
    }
}

fn check_int_code(
    map: &serde_json::Map<String, Value>,
    key: &str,
    expected: i64,
) -> (DeliveryOutcome, String) {
    let Some(val) = map.get(key).and_then(Value::as_i64) else {
        return (
            DeliveryOutcome::FailedTerminal,
            format!("UNKNOWN: missing valid {key}"),
        );
    };
    if val != expected {
        return (
            DeliveryOutcome::FailedTerminal,
            format!("REJECTED: {key}={val}"),
        );
    }
    (
        DeliveryOutcome::Ok,
        "ACCEPTED: remote service accepted".to_string(),
    )
}

fn is_benign_error_value(val: &Value) -> bool {
    match val {
        Value::Null | Value::Bool(false) => true,
        Value::String(s) => s.is_empty(),
        Value::Number(n) => {
            n.as_i64() == Some(0) || n.as_u64() == Some(0) || n.as_f64() == Some(0.0)
        }
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        Value::Bool(true) => false,
    }
}

/// Returns `"<scheme>://***"` without exposing host, path, query, or credentials.
pub fn sanitize_url_scheme(raw: &str) -> String {
    if let Some((scheme, _)) = raw.trim().split_once("://") {
        let mut chars = scheme.chars();
        if let Some(first) = chars.next() {
            if first.is_ascii_alphabetic()
                && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
            {
                return format!("{scheme}://***");
            }
        }
    }
    "***".to_string()
}

fn parse_apprise_ntfy(raw: &str, use_tls: bool) -> Option<NtfyConfig> {
    let (_, rest) = raw.split_once("://")?;
    let http_scheme = if use_tls { "https" } else { "http" };
    let parsed = Url::parse(&format!("{http_scheme}://{rest}")).ok()?;
    let host = parsed.host_str()?;
    let path_topic = parsed.path().trim_matches('/');

    let mut cfg = NtfyConfig::default();
    if path_topic.is_empty() {
        // Handle `ntfy://topic` shorthand when no path is given.
        if host.is_empty() {
            return None;
        }
        cfg.server = "https://ntfy.sh".to_string();
        cfg.topic = host.to_string();
    } else {
        cfg.server = match parsed.port() {
            Some(port) => format!("{http_scheme}://{host}:{port}"),
            None => format!("{http_scheme}://{host}"),
        };
        cfg.topic = path_topic.to_string();
    }

    if !parsed.username().is_empty() && parsed.password().is_none() {
        cfg.token = parsed.username().to_string();
    }
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "token" if !v.is_empty() => cfg.token = v.into_owned(),
            "priority" => {
                if let Ok(p) = v.parse::<i32>() {
                    cfg.priority = p;
                }
            }
            _ => {}
        }
    }
    Some(cfg)
}

fn parse_apprise_bark(raw: &str, use_tls: bool) -> Option<BarkConfig> {
    let (_, rest) = raw.split_once("://")?;
    let http_scheme = if use_tls { "https" } else { "http" };
    let parsed = Url::parse(&format!("{http_scheme}://{rest}")).ok()?;
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }

    let mut cfg = BarkConfig {
        server: match parsed.port() {
            Some(port) => format!("{http_scheme}://{host}:{port}"),
            None => format!("{http_scheme}://{host}"),
        },
        ..BarkConfig::default()
    };

    let path_key = parsed.path().trim_matches('/');
    if !path_key.is_empty() {
        cfg.key = path_key.to_string();
    } else if !parsed.username().is_empty() {
        cfg.key = parsed.username().to_string();
    } else {
        return None;
    }

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "sound" if !v.is_empty() => cfg.sound = v.into_owned(),
            "level" if !v.is_empty() => cfg.level = v.into_owned(),
            _ => {}
        }
    }
    Some(cfg)
}

fn parse_apprise_tgram(rest: &str) -> Option<TelegramConfig> {
    let (path_part, query_part) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let mut parts = path_part
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty());
    let bot_token = parts.next()?.trim();
    let mut chat_id = parts.next().map(str::trim).unwrap_or_default().to_string();

    if chat_id.is_empty() {
        if let Some(q) = query_part {
            for pair in q.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "chat_id" && !v.trim().is_empty() {
                        chat_id = v.trim().to_string();
                        break;
                    }
                }
            }
        }
    }

    if bot_token.is_empty() || chat_id.is_empty() {
        return None;
    }
    Some(TelegramConfig {
        bot_token: bot_token.to_string(),
        chat_id,
    })
}

pub(crate) fn notice_kind_str(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::Outage => "outage",
        NoticeKind::Recovery => "recovery",
        NoticeKind::LowBattery => "low_battery",
        NoticeKind::Offline => "offline",
        NoticeKind::Shutdown => "shutdown",
        NoticeKind::Digest => "digest",
        NoticeKind::Startup => "startup",
        NoticeKind::Test => "test",
    }
}

pub(crate) fn notice_level_str(level: NoticeLevel) -> &'static str {
    match level {
        NoticeLevel::Info => "info",
        NoticeLevel::Success => "success",
        NoticeLevel::Warning => "warning",
        NoticeLevel::Error => "error",
    }
}

pub(crate) fn normalize_channels(channels: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(channels.len());
    for ch in channels {
        let norm = ch.trim().to_ascii_lowercase();
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

pub(crate) fn build_audit_record(notice: &Notice, results: &[ChannelResult]) -> NotifyAuditRecord {
    let now_utc = Utc::now();
    let now_local = Local::now();
    NotifyAuditRecord {
        id: 0,
        ts_epoch: now_utc.timestamp_millis() as f64 / 1000.0,
        time_local: now_local.format("%Y-%m-%d %H:%M:%S").to_string(),
        event_type: notice_kind_str(notice.kind).to_string(),
        title: notice.title.clone(),
        body: notice.body.clone(),
        level: notice_level_str(notice.level).to_string(),
        success: results.iter().any(ChannelResult::is_ok),
        results: results.iter().map(ChannelResult::to_ipc).collect(),
    }
}

/// Immediately sends a test notification to `specific_channel` or all `effective_channels`.
pub async fn send_test_notify(
    cfg: &PushConfig,
    effective_channels: &[String],
    specific_channel: Option<&str>,
    title: &str,
    body: &str,
) -> NotifyAuditRecord {
    let sender = HttpChannelSender::new();
    send_test_notify_with_backend(
        &sender,
        cfg,
        effective_channels,
        specific_channel,
        title,
        body,
    )
    .await
}

/// Sends a test notification using a custom [`DeliveryBackend`] (useful for tests).
pub async fn send_test_notify_with_backend<B: DeliveryBackend + ?Sized>(
    backend: &B,
    cfg: &PushConfig,
    effective_channels: &[String],
    specific_channel: Option<&str>,
    title: &str,
    body: &str,
) -> NotifyAuditRecord {
    let targets: Vec<String> = match specific_channel.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ch) => vec![ch.to_ascii_lowercase()],
        None => normalize_channels(effective_channels),
    };

    let notice = Notice {
        scope: String::new(),
        kind: NoticeKind::Test,
        level: NoticeLevel::Info,
        title: title.to_string(),
        body: body.to_string(),
        urgent: false,
    };

    let mut results = Vec::with_capacity(targets.len());
    for channel in &targets {
        let res = backend.send_channel(cfg, channel, &notice).await;
        results.push(res);
    }
    build_audit_record(&notice, &results)
}
