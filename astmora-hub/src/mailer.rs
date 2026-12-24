use std::{sync::Arc, time::Duration};

use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::ServerName;
use serde_json::json;
use thiserror::Error;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;

const MAIL_IO_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Error)]
pub enum MailerError {
    #[error("email verification service is not configured on this hub")]
    NotConfigured,
    #[error("invalid email configuration: {0}")]
    InvalidConfig(String),
    #[error("email delivery failed: {0}")]
    Delivery(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtpTlsMode {
    Auto,
    Implicit,
    StartTls,
    None,
}

impl SmtpTlsMode {
    fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "implicit" | "ssl" | "smtps" | "tls" => Self::Implicit,
            "starttls" => Self::StartTls,
            "none" | "plain" | "off" => Self::None,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub tls: SmtpTlsMode,
}

#[derive(Clone, Debug)]
pub struct ResendConfig {
    pub api_key: String,
    pub endpoint: String,
}

#[derive(Clone, Debug)]
pub struct MailerConfig {
    pub from: String,
    pub resend: Option<ResendConfig>,
    pub smtp: Option<SmtpConfig>,
    pub dev_log_code: bool,
    pub dev_echo_code: bool,
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn env_truthy(key: &str) -> bool {
    matches!(
        env_non_empty(key)
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

impl MailerConfig {
    pub fn from_env() -> Self {
        let from = env_non_empty("ASTMORA_HUB_EMAIL_FROM")
            .unwrap_or_else(|| "Astmora <noreply@astmora.ai>".to_owned());

        let resend = env_non_empty("ASTMORA_HUB_RESEND_API_KEY").map(|api_key| ResendConfig {
            api_key,
            endpoint: env_non_empty("ASTMORA_HUB_RESEND_ENDPOINT")
                .unwrap_or_else(|| "https://api.resend.com/emails".to_owned()),
        });

        let smtp = env_non_empty("ASTMORA_HUB_SMTP_HOST").map(|host| {
            let port = env_non_empty("ASTMORA_HUB_SMTP_PORT")
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(465);
            let tls = env_non_empty("ASTMORA_HUB_SMTP_TLS")
                .map(|s| SmtpTlsMode::from_str_lossy(&s))
                .unwrap_or(SmtpTlsMode::Auto);
            SmtpConfig {
                host,
                port,
                username: env_non_empty("ASTMORA_HUB_SMTP_USER"),
                password: env_non_empty("ASTMORA_HUB_SMTP_PASS"),
                tls,
            }
        });

        let dev_echo_code = env_truthy("ASTMORA_HUB_DEV_ECHO_EMAIL_CODE");
        let dev_log_code = dev_echo_code || env_truthy("ASTMORA_HUB_DEV_LOG_EMAIL_CODE");

        Self {
            from,
            resend,
            smtp,
            dev_log_code,
            dev_echo_code,
        }
    }

    pub fn is_configured(&self) -> bool {
        self.resend.is_some() || self.smtp.is_some() || self.dev_log_code
    }
}

#[derive(Clone)]
pub struct EmailMailer {
    config: MailerConfig,
    http: reqwest::Client,
}

impl EmailMailer {
    pub fn new(config: MailerConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(MAIL_IO_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, http }
    }

    pub fn is_configured(&self) -> bool {
        self.config.is_configured()
    }

    pub fn dev_echo_code(&self) -> bool {
        self.config.dev_echo_code
    }

    pub async fn send_verification_code(
        &self,
        to_email: &str,
        code: &str,
        purpose: &str,
        expires_in_mins: u64,
    ) -> Result<(), MailerError> {
        let action_cn = if purpose == "register" {
            "注册账号"
        } else {
            "登录账号"
        };
        let action_en = if purpose == "register" {
            "sign up"
        } else {
            "sign in"
        };
        let subject = format!("[Astmora] 你的{action_cn}验证码：{code}");
        let text_body = format!(
            "你好，\n\n你正在使用此邮箱{action_cn} Astmora。\n\n验证码：{code}\n有效期：{expires_in_mins} 分钟。\n\n如果不是你本人操作，请忽略此邮件。\n\n---\nYour Astmora {action_en} verification code is: {code} (valid for {expires_in_mins} minutes).\n"
        );
        let html_body = format!(
            r#"<div style="font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;max-width:480px;margin:0 auto;padding:24px;color:#111827;">
  <h2 style="margin:0 0 12px;font-size:20px;">Astmora 邮箱验证</h2>
  <p style="margin:0 0 16px;font-size:14px;line-height:1.6;color:#4b5563;">你正在使用该邮箱{action_cn} Astmora，请在客户端输入下方 6 位验证码：</p>
  <div style="background:#f3f4f6;border-radius:12px;padding:18px 24px;text-align:center;margin:20px 0;">
    <span style="font-size:32px;font-weight:700;letter-spacing:8px;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;color:#111827;">{code}</span>
  </div>
  <p style="margin:0 0 8px;font-size:13px;color:#6b7280;">验证码将在 <strong>{expires_in_mins} 分钟</strong>后失效，请勿向他人泄露。</p>
  <p style="margin:0;font-size:12px;color:#9ca3af;">Your Astmora {action_en} code is {code}. If you did not request this, you can safely ignore this email.</p>
</div>"#
        );

        if let Some(resend) = &self.config.resend {
            self.send_via_resend(resend, to_email, &subject, &text_body, &html_body)
                .await?;
            return Ok(());
        }

        if let Some(smtp) = &self.config.smtp {
            self.send_via_smtp(smtp, to_email, &subject, &text_body, &html_body)
                .await?;
            return Ok(());
        }

        if self.config.dev_log_code {
            tracing::info!(
                email = %to_email,
                purpose = %purpose,
                code = %code,
                expires_in_mins,
                "dev-mode email verification code (no SMTP/Resend configured)"
            );
            return Ok(());
        }

        Err(MailerError::NotConfigured)
    }

    async fn send_via_resend(
        &self,
        resend: &ResendConfig,
        to_email: &str,
        subject: &str,
        text_body: &str,
        html_body: &str,
    ) -> Result<(), MailerError> {
        let payload = json!({
            "from": self.config.from,
            "to": [to_email],
            "subject": subject,
            "text": text_body,
            "html": html_body,
        });
        let resp = self
            .http
            .post(&resend.endpoint)
            .bearer_auth(&resend.api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| MailerError::Delivery(format!("resend request failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(MailerError::Delivery(format!(
                "resend returned HTTP {status}: {}",
                body.chars().take(240).collect::<String>()
            )));
        }
        Ok(())
    }

    async fn send_via_smtp(
        &self,
        smtp: &SmtpConfig,
        to_email: &str,
        subject: &str,
        text_body: &str,
        html_body: &str,
    ) -> Result<(), MailerError> {
        let from_addr = extract_bare_email(&self.config.from)
            .ok_or_else(|| MailerError::InvalidConfig("invalid ASTMORA_HUB_EMAIL_FROM".into()))?;
        let raw_msg = build_mime_message(&self.config.from, to_email, subject, text_body, html_body);
        let addr = format!("{}:{}", smtp.host, smtp.port);

        let tcp = timeout(MAIL_IO_TIMEOUT, TcpStream::connect(&addr))
            .await
            .map_err(|_| MailerError::Delivery(format!("SMTP connect timeout to {addr}")))?
            .map_err(|e| MailerError::Delivery(format!("SMTP connect to {addr} failed: {e}")))?;

        let tls_mode = match smtp.tls {
            SmtpTlsMode::Auto => {
                if smtp.port == 465 {
                    SmtpTlsMode::Implicit
                } else if smtp.port == 587 {
                    SmtpTlsMode::StartTls
                } else {
                    SmtpTlsMode::None
                }
            }
            other => other,
        };

        match tls_mode {
            SmtpTlsMode::Implicit => {
                let tls_stream = upgrade_tls(tcp, &smtp.host).await?;
                smtp_session(tls_stream, smtp, &from_addr, to_email, &raw_msg).await
            }
            SmtpTlsMode::StartTls => {
                let mut reader = BufReader::new(tcp);
                let (code, _) = smtp_read_response(&mut reader).await?;
                if code != 220 {
                    return Err(MailerError::Delivery(format!(
                        "unexpected SMTP greeting {code}"
                    )));
                }
                smtp_send_cmd(&mut reader, "EHLO astmora-hub.local", &[250]).await?;
                smtp_send_cmd(&mut reader, "STARTTLS", &[220]).await?;
                let tcp = reader.into_inner();
                let tls_stream = upgrade_tls(tcp, &smtp.host).await?;
                smtp_session_after_starttls(tls_stream, smtp, &from_addr, to_email, &raw_msg).await
            }
            SmtpTlsMode::None | SmtpTlsMode::Auto => {
                smtp_session(tcp, smtp, &from_addr, to_email, &raw_msg).await
            }
        }
    }
}

async fn upgrade_tls(
    tcp: TcpStream,
    host: &str,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, MailerError> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| MailerError::Delivery(format!("rustls protocol init failed: {e}")))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(cfg));
    let server_name = ServerName::try_from(host.to_owned())
        .map_err(|_| MailerError::InvalidConfig(format!("invalid SMTP host '{host}'")))?;
    timeout(MAIL_IO_TIMEOUT, connector.connect(server_name, tcp))
        .await
        .map_err(|_| MailerError::Delivery("SMTP TLS handshake timed out".into()))?
        .map_err(|e| MailerError::Delivery(format!("SMTP TLS handshake failed: {e}")))
}

async fn smtp_session<S>(
    stream: S,
    smtp: &SmtpConfig,
    from_addr: &str,
    to_email: &str,
    raw_msg: &str,
) -> Result<(), MailerError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(stream);
    let (code, _) = smtp_read_response(&mut reader).await?;
    if code != 220 {
        return Err(MailerError::Delivery(format!(
            "unexpected SMTP greeting {code}"
        )));
    }
    smtp_send_after_greeting(&mut reader, smtp, from_addr, to_email, raw_msg).await
}

async fn smtp_session_after_starttls<S>(
    stream: S,
    smtp: &SmtpConfig,
    from_addr: &str,
    to_email: &str,
    raw_msg: &str,
) -> Result<(), MailerError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(stream);
    smtp_send_after_greeting(&mut reader, smtp, from_addr, to_email, raw_msg).await
}

async fn smtp_send_after_greeting<S>(
    reader: &mut BufReader<S>,
    smtp: &SmtpConfig,
    from_addr: &str,
    to_email: &str,
    raw_msg: &str,
) -> Result<(), MailerError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let ehlo_resp = smtp_send_cmd(reader, "EHLO astmora-hub.local", &[250]).await?;

    if let (Some(user), Some(pass)) = (&smtp.username, &smtp.password) {
        let upper = ehlo_resp.to_ascii_uppercase();
        if upper.contains("LOGIN") && !upper.contains("PLAIN") {
            smtp_send_cmd(reader, "AUTH LOGIN", &[334]).await?;
            smtp_send_cmd(reader, &B64_STD.encode(user.as_bytes()), &[334]).await?;
            smtp_send_cmd(reader, &B64_STD.encode(pass.as_bytes()), &[235]).await?;
        } else {
            let mut plain_buf = Vec::with_capacity(user.len() + pass.len() + 2);
            plain_buf.push(0);
            plain_buf.extend_from_slice(user.as_bytes());
            plain_buf.push(0);
            plain_buf.extend_from_slice(pass.as_bytes());
            let cmd = format!("AUTH PLAIN {}", B64_STD.encode(&plain_buf));
            smtp_send_cmd(reader, &cmd, &[235]).await?;
        }
    }

    smtp_send_cmd(reader, &format!("MAIL FROM:<{from_addr}>"), &[250]).await?;
    smtp_send_cmd(reader, &format!("RCPT TO:<{to_email}>"), &[250, 251]).await?;
    smtp_send_cmd(reader, "DATA", &[354]).await?;

    let mut stuffed = String::with_capacity(raw_msg.len() + 16);
    for line in raw_msg.split("\r\n") {
        if line.starts_with('.') {
            stuffed.push('.');
        }
        stuffed.push_str(line);
        stuffed.push_str("\r\n");
    }
    stuffed.push_str(".\r\n");

    timeout(MAIL_IO_TIMEOUT, reader.get_mut().write_all(stuffed.as_bytes()))
        .await
        .map_err(|_| MailerError::Delivery("SMTP DATA write timed out".into()))?
        .map_err(|e| MailerError::Delivery(format!("SMTP DATA write failed: {e}")))?;
    timeout(MAIL_IO_TIMEOUT, reader.get_mut().flush())
        .await
        .map_err(|_| MailerError::Delivery("SMTP DATA flush timed out".into()))?
        .map_err(|e| MailerError::Delivery(format!("SMTP DATA flush failed: {e}")))?;

    let (data_code, data_msg) = smtp_read_response(reader).await?;
    if data_code != 250 {
        return Err(MailerError::Delivery(format!(
            "SMTP DATA rejected ({data_code}): {data_msg}"
        )));
    }
    let _ = smtp_send_cmd(reader, "QUIT", &[221, 250]).await;
    Ok(())
}

async fn smtp_send_cmd<S>(
    reader: &mut BufReader<S>,
    cmd: &str,
    expected: &[u16],
) -> Result<String, MailerError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let wire = format!("{cmd}\r\n");
    timeout(MAIL_IO_TIMEOUT, reader.get_mut().write_all(wire.as_bytes()))
        .await
        .map_err(|_| MailerError::Delivery("SMTP write timed out".into()))?
        .map_err(|e| MailerError::Delivery(format!("SMTP write failed: {e}")))?;
    timeout(MAIL_IO_TIMEOUT, reader.get_mut().flush())
        .await
        .map_err(|_| MailerError::Delivery("SMTP flush timed out".into()))?
        .map_err(|e| MailerError::Delivery(format!("SMTP flush failed: {e}")))?;
    let (code, body) = smtp_read_response(reader).await?;
    if !expected.contains(&code) {
        return Err(MailerError::Delivery(format!(
            "SMTP unexpected response {code}: {body}"
        )));
    }
    Ok(body)
}

async fn smtp_read_response<S>(reader: &mut BufReader<S>) -> Result<(u16, String), MailerError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut full = String::new();
    let mut last_code = 0u16;
    for _ in 0..64 {
        let mut line = String::new();
        let n = timeout(MAIL_IO_TIMEOUT, reader.read_line(&mut line))
            .await
            .map_err(|_| MailerError::Delivery("SMTP read timed out".into()))?
            .map_err(|e| MailerError::Delivery(format!("SMTP read failed: {e}")))?;
        if n == 0 {
            return Err(MailerError::Delivery("SMTP connection closed unexpectedly".into()));
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.len() >= 3 {
            if let Ok(code) = trimmed[..3].parse::<u16>() {
                last_code = code;
            }
        }
        if !full.is_empty() {
            full.push('\n');
        }
        full.push_str(trimmed);
        if trimmed.len() < 4 || trimmed.as_bytes()[3] != b'-' {
            return Ok((last_code, full));
        }
    }
    Err(MailerError::Delivery("SMTP response exceeded max lines".into()))
}

fn extract_bare_email(from_header: &str) -> Option<String> {
    let trimmed = from_header.trim();
    if let (Some(start), Some(end)) = (trimmed.find('<'), trimmed.rfind('>')) {
        if end > start + 1 {
            let inner = trimmed[start + 1..end].trim();
            if inner.contains('@') && !inner.contains(['\r', '\n']) {
                return Some(inner.to_owned());
            }
        }
    }
    if trimmed.contains('@') && !trimmed.contains([' ', '\r', '\n']) {
        return Some(trimmed.to_owned());
    }
    None
}

fn build_mime_message(
    from: &str,
    to: &str,
    subject: &str,
    text_body: &str,
    html_body: &str,
) -> String {
    let boundary = format!("astmora-alt-{}", uuid::Uuid::new_v4().simple());
    let encoded_subject = format!("=?UTF-8?B?{}?=", B64_STD.encode(subject.as_bytes()));
    let text_b64 = B64_STD.encode(text_body.as_bytes());
    let html_b64 = B64_STD.encode(html_body.as_bytes());
    let date = chrono::Utc::now().to_rfc2822();
    let msg_id = format!("<{}@astmora.ai>", uuid::Uuid::new_v4().simple());
    format!(
        "From: {from}\r\n\
         To: <{to}>\r\n\
         Subject: {encoded_subject}\r\n\
         Date: {date}\r\n\
         Message-ID: {msg_id}\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: multipart/alternative; boundary=\"{boundary}\"\r\n\
         \r\n\
         --{boundary}\r\n\
         Content-Type: text/plain; charset=\"UTF-8\"\r\n\
         Content-Transfer-Encoding: base64\r\n\
         \r\n\
         {text_b64}\r\n\
         --{boundary}\r\n\
         Content-Type: text/html; charset=\"UTF-8\"\r\n\
         Content-Transfer-Encoding: base64\r\n\
         \r\n\
         {html_b64}\r\n\
         --{boundary}--"
    )
}
