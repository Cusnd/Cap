use std::time::Duration;

use reqwest::{Method, Response, StatusCode, Url, header};
use serde_json::{Value, json};

use crate::drive_oauth;

pub(crate) const FOLDER: &str = "Google Drive / Cap Local";
const ORIGIN: &str = "https://www.googleapis.com";
const FILE_FIELDS: &str = "id,size,sha256Checksum,webViewLink";
const NETWORK: &str = "暂时无法连接 Google Drive，请检查网络。";
const ACCOUNT: &str = "Google Drive 授权已更改，请重新开始上传。";
const INVALID: &str = "Google Drive 返回了无效的数据。";
const LIMIT: &str = "Google Drive 暂时限制了请求，请稍后重试。";
static FOLDER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) struct Uploaded {
    pub name: String,
    pub url: String,
}

#[derive(Clone)]
pub(crate) struct Client {
    http: reqwest::Client,
    generation: u64,
}

pub(crate) enum Receipt {
    Offset(u64),
    Complete(Value),
    Expired,
}

fn id(value: &Value) -> Result<&str, String> {
    value
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        .ok_or_else(|| INVALID.into())
}

fn transient(status: StatusCode, reason: &str) -> bool {
    status.is_server_error()
        || matches!(status.as_u16(), 408 | 429)
        || matches!(
            reason,
            "rateLimitExceeded" | "userRateLimitExceeded" | "quotaExceeded" | "backendError"
        )
}

fn message(status: StatusCode, reason: &str) -> &'static str {
    match reason {
        "storageQuotaExceeded" => "Google Drive 空间不足，请释放空间后重试。",
        "dailyLimitExceeded" => "Google Drive 的当日配额已用完。",
        _ if status == StatusCode::UNAUTHORIZED => "Google 授权已失效，请在设置中重新连接。",
        _ if transient(status, reason) => LIMIT,
        _ if status == StatusCode::FORBIDDEN => {
            "Google Drive 拒绝访问。请确认已启用 Drive API 且账号拥有写入权限。"
        }
        _ => "Google Drive 请求失败，请检查授权和云端文件夹。",
    }
}

async fn reason(response: Response) -> String {
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    body.pointer("/error/errors/0/reason")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

async fn backoff(attempt: u32) {
    tokio::time::sleep(Duration::from_secs(1 << attempt.min(5))).await;
}

pub(crate) fn received_offset(value: Option<&header::HeaderValue>) -> Result<u64, String> {
    let Some(value) = value else { return Ok(0) };
    value
        .to_str()
        .ok()
        .and_then(|v| v.strip_prefix("bytes=0-"))
        .and_then(|n| n.parse::<u64>().ok())
        .and_then(|end| end.checked_add(1))
        .ok_or_else(|| INVALID.into())
}

fn valid_session(url: &Url) -> bool {
    url.scheme() == "https"
        && matches!(
            url.host_str(),
            Some(
                "www.googleapis.com"
                    | "drive.googleapis.com"
                    | "content.googleapis.com"
                    | "upload.googleapis.com"
            )
        )
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.path().starts_with("/upload/drive/")
}

impl Client {
    pub(crate) fn connect() -> Result<Self, String> {
        let generation = drive_oauth::generation();
        if !drive_oauth::is_connected() {
            return Err("请先在「设置 → Google Drive」中连接 Google 账号。".into());
        }
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(90))
            .build()
            .map_err(|_| NETWORK)?;
        Ok(Self { http, generation })
    }

    pub(crate) fn ensure_current(&self) -> Result<(), String> {
        if self.generation != drive_oauth::generation() {
            return Err(ACCOUNT.into());
        }
        Ok(())
    }

    async fn token(&self, refresh: bool) -> Result<String, String> {
        self.ensure_current()?;
        let value = if refresh {
            drive_oauth::refresh_access_token().await?
        } else {
            drive_oauth::access_token().await?
        };
        self.ensure_current()?;
        Ok(value)
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        safe_to_retry: bool,
    ) -> Result<Response, String> {
        let mut refreshed = false;
        let mut refresh = false;
        for attempt in 0..=5 {
            let token = self.token(refresh).await?;
            refresh = false;
            let req = request.try_clone().ok_or(INVALID)?.bearer_auth(token);
            match req.send().await {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) if response.status() == StatusCode::UNAUTHORIZED && !refreshed => {
                    refreshed = true;
                    refresh = true;
                    continue;
                }
                Ok(response) => {
                    let status = response.status();
                    let why = reason(response).await;
                    if attempt == 5
                        || !transient(status, &why)
                        || (!safe_to_retry && status.is_server_error())
                    {
                        return Err(message(status, &why).into());
                    }
                }
                Err(_) if !safe_to_retry || attempt == 5 => return Err(NETWORK.into()),
                Err(_) => {}
            }
            backoff(attempt).await;
        }
        Err(NETWORK.into())
    }

    async fn folder(&self) -> Result<String, String> {
        let _guard = FOLDER_LOCK.lock().await;
        let url = format!("{ORIGIN}/drive/v3/files");
        let query = "trashed = false and 'root' in parents and mimeType = 'application/vnd.google-apps.folder' and appProperties has { key='capLocalRoot' and value='v1' }";
        let request = self.http.get(&url).query(&[
            ("q", query),
            ("spaces", "drive"),
            ("fields", "files(id)"),
            ("pageSize", "1"),
        ]);
        let found = self
            .send(request, true)
            .await?
            .json::<Value>()
            .await
            .map_err(|_| INVALID)?;
        if let Some(first) = found["files"].as_array().ok_or(INVALID)?.first() {
            return Ok(id(first)?.to_owned());
        }
        let request = self.http.post(url).query(&[("fields","id")])
            .json(&json!({"name":"Cap Local","mimeType":"application/vnd.google-apps.folder","appProperties":{"capLocalRoot":"v1"}}));
        let created = self
            .send(request, false)
            .await?
            .json::<Value>()
            .await
            .map_err(|_| INVALID)?;
        Ok(id(&created)?.to_owned())
    }

    pub(crate) async fn begin(&self, name: &str, mime: &str) -> Result<Url, String> {
        let parent = self.folder().await?;
        let req = self
            .http
            .post(format!("{ORIGIN}/upload/drive/v3/files"))
            .query(&[("uploadType", "resumable"), ("fields", FILE_FIELDS)])
            .header("X-Upload-Content-Type", mime)
            .json(&json!({"name":name, "parents":[parent], "mimeType":mime}));
        let response = self.send(req, true).await?;
        let url = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| Url::parse(v).ok())
            .filter(valid_session)
            .ok_or(INVALID)?;
        Ok(url)
    }

    pub(crate) async fn chunk(
        &self,
        url: &Url,
        offset: u64,
        bytes: &[u8],
        total: Option<u64>,
        mime: &str,
    ) -> Result<Receipt, String> {
        let length = total.map(|n| n.to_string()).unwrap_or_else(|| "*".into());
        let end = offset.checked_add(bytes.len() as u64).ok_or(INVALID)?;
        if bytes.is_empty() || total.is_some_and(|n| n < end) {
            return Err(INVALID.into());
        }
        let mut probe = false;
        let mut refreshed = false;
        let mut refresh = false;
        for attempt in 0..=6 {
            let token = self.token(refresh).await?;
            refresh = false;
            let request = self
                .http
                .request(Method::PUT, url.clone())
                .bearer_auth(token);
            let request = if probe {
                request
                    .header(header::CONTENT_RANGE, format!("bytes */{length}"))
                    .header(header::CONTENT_LENGTH, 0)
            } else {
                request
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {offset}-{}/{length}", end - 1),
                    )
                    .header(header::CONTENT_TYPE, mime)
                    .body(bytes.to_vec())
            };
            match request.send().await {
                Ok(response) if response.status().is_success() => {
                    if total != Some(end) {
                        return Err(INVALID.into());
                    }
                    let value = response
                        .json::<Value>()
                        .await
                        .map_err(|_| "云端已接收文件，但未能读取上传回执，请在 Drive 中检查。")?;
                    return Ok(Receipt::Complete(value));
                }
                Ok(response) if response.status().as_u16() == 308 => {
                    let received = received_offset(response.headers().get(header::RANGE))?;
                    if received > end {
                        return Err(INVALID.into());
                    }
                    if received < offset {
                        return Ok(Receipt::Expired);
                    }
                    if received > offset && total != Some(received) {
                        return Ok(Receipt::Offset(received));
                    }
                    probe = total == Some(received);
                    if !probe && attempt > 0 {
                        backoff(attempt - 1).await;
                    }
                    continue;
                }
                Ok(response) if matches!(response.status().as_u16(), 404 | 410) => {
                    return Ok(Receipt::Expired);
                }
                Ok(response) if response.status() == StatusCode::UNAUTHORIZED && !refreshed => {
                    refreshed = true;
                    refresh = true;
                    continue;
                }
                Ok(response) => {
                    let status = response.status();
                    let why = reason(response).await;
                    if attempt == 6 || !transient(status, &why) {
                        return Err(message(status, &why).into());
                    }
                }
                Err(_) if attempt == 6 => return Err(NETWORK.into()),
                Err(_) => {}
            }
            probe = true;
            backoff(attempt).await;
        }
        Err("上传进度未能确认，请检查 Google Drive。".into())
    }

    pub(crate) async fn verify_and_share(
        &self,
        mut value: Value,
        size: u64,
        hash: &str,
        share: bool,
    ) -> Result<String, String> {
        self.ensure_current()?;
        let file_id = id(&value)?.to_string();
        if !value["sha256Checksum"].is_string() || !value["size"].is_string() {
            let req = self
                .http
                .get(format!("{ORIGIN}/drive/v3/files/{file_id}"))
                .query(&[("fields", FILE_FIELDS)]);
            value = self
                .send(req, true)
                .await?
                .json()
                .await
                .map_err(|_| INVALID)?;
        }
        if id(&value)? != file_id
            || value["size"].as_str().and_then(|n| n.parse::<u64>().ok()) != Some(size)
            || !value["sha256Checksum"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(hash))
        {
            return Err("云端文件校验未通过，未自动分享。请使用保留在本机的原始录像。".into());
        }
        let view_link = |metadata: &Value| {
            metadata["webViewLink"]
                .as_str()
                .and_then(|s| Url::parse(s).ok())
                .filter(|u| {
                    u.scheme() == "https"
                        && u.host_str() == Some("drive.google.com")
                        && u.path().contains(&file_id)
                })
                .map(|u| u.to_string())
        };
        let mut url = view_link(&value)
            .unwrap_or_else(|| format!("https://drive.google.com/file/d/{file_id}/view"));
        if share {
            let req = self
                .http
                .post(format!("{ORIGIN}/drive/v3/files/{file_id}/permissions"))
                .query(&[("fields", "id,type,role,allowFileDiscovery")])
                .json(&json!({"type":"anyone","role":"reader","allowFileDiscovery":false}));
            let shared = match self.send(req, false).await {
                Ok(response) => response.json::<Value>().await.is_ok_and(|v| {
                    v["type"] == "anyone"
                        && v["role"] == "reader"
                        && v["allowFileDiscovery"] != true
                }),
                Err(_) => false,
            };
            if !shared {
                return Err(format!(
                    "已上传，但未能确认匿名查看权限。请在 Google Drive 中核对共享设置。文件地址 {url}"
                ));
            }
            // Drive may add a resource key to webViewLink when a file is shared.
            let request = self
                .http
                .get(format!("{ORIGIN}/drive/v3/files/{file_id}"))
                .query(&[("fields", "id,webViewLink")]);
            let fresh = self.send(request, true).await;
            if let Ok(response) = fresh
                && let Ok(metadata) = response.json::<Value>().await
                && id(&metadata).ok() == Some(file_id.as_str())
                && let Some(link) = view_link(&metadata)
            {
                url = link;
            } else {
                return Err(format!(
                    "视频已设为链接共享，但未取得最终查看链接。请在 Google Drive 中复制链接。文件地址 {url}"
                ));
            }
        }
        self.ensure_current()?;
        Ok(url)
    }
}

pub(crate) async fn check_connection() -> Result<(), String> {
    let client = Client::connect()?;
    let request = client
        .http
        .get(format!("{ORIGIN}/drive/v3/about"))
        .query(&[("fields", "storageQuota(limit,usage)")]);
    client.send(request, true).await?;
    Ok(())
}
