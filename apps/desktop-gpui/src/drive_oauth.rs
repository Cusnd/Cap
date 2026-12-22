use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const CLIENT_ERROR: &str = "请选择 Google Cloud 下载的“桌面应用”OAuth 客户端 JSON 文件。";
const STORE_ERROR: &str = "无法安全保存 Google 授权。请检查 Windows 用户和本地磁盘权限。";
const RECONNECT: &str = "Google 授权不可用，请在设置中重新连接 Google Drive。";
const INTERRUPTED: &str = "Google 连接已更改，请重试。";
const NETWORK_ERROR: &str = "无法连接 Google 授权服务，请检查网络后重试。";
const INVALID_TOKEN: &str = "未取得有效的 Google Drive 授权，请重试。";
const CALLBACK_ERROR: &str = "无法接收本机授权回调，请检查网络设置后重试。";
const DENIED: &str = "Google Drive 授权未完成。";
const MAX_INPUT: u64 = 64 * 1024;

#[derive(Deserialize)]
struct ClientFile {
    installed: DesktopClient,
}

#[derive(Serialize, Deserialize)]
struct DesktopClient {
    client_id: String,
    client_secret: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Grant {
    client: DesktopClient,
    refresh_token: String,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    expires_in: u64,
    token_type: String,
    refresh_token: Option<String>,
    scope: Option<String>,
}

type CachedToken = Option<(String, Instant)>;
static SESSION: Mutex<CachedToken> = Mutex::new(None);
static CONNECTED: OnceLock<AtomicBool> = OnceLock::new();
static GENERATION: AtomicU64 = AtomicU64::new(0);
static AUTHORIZING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static REFRESHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn session() -> MutexGuard<'static, CachedToken> {
    SESSION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn grant_path() -> PathBuf {
    crate::store::app_data_dir().join("google-drive-v1.dpapi")
}

fn connected() -> &'static AtomicBool {
    CONNECTED.get_or_init(|| AtomicBool::new(grant_path().is_file()))
}

pub(crate) fn is_connected() -> bool {
    connected().load(Ordering::Acquire)
}

pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

fn change_account(mut cache: MutexGuard<'static, CachedToken>, next: CachedToken) {
    *cache = next;
    connected().store(cache.is_some(), Ordering::Release);
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

pub(crate) fn disconnect() -> Result<(), String> {
    let cache = session();
    if let Err(error) = fs::remove_file(grant_path())
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err("无法删除本机保存的 Google 授权，请检查文件权限。".into());
    }
    change_account(cache, None);
    Ok(())
}

fn read_limited(path: &Path, message: &'static str) -> Result<Vec<u8>, String> {
    let mut input = fs::File::open(path).map_err(|_| message)?;
    let metadata = input.metadata().map_err(|_| message)?;
    if !metadata.is_file() || metadata.len() > MAX_INPUT {
        return Err(message.into());
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut input, MAX_INPUT + 1),
        &mut bytes,
    )
    .map_err(|_| message)?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err(message.into());
    }
    Ok(bytes)
}

fn parse_client(bytes: &[u8]) -> Result<DesktopClient, String> {
    let file: ClientFile =
        serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
            .map_err(|_| CLIENT_ERROR)?;
    let client = file.installed;
    let id = client
        .client_id
        .strip_suffix(".apps.googleusercontent.com")
        .ok_or(CLIENT_ERROR)?;
    if id.is_empty()
        || id.len() > 256
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || client
            .client_secret
            .as_ref()
            .is_some_and(|s| s.len() > 1024 || s.trim().is_empty())
    {
        return Err(CLIENT_ERROR.into());
    }
    Ok(client)
}

fn save_grant(path: &Path, grant: &Grant) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(grant).map_err(|_| STORE_ERROR)?;
    let encrypted = secure::transform(&bytes, true);
    bytes.fill(0);
    let encrypted = encrypted?;
    let directory = path.parent().ok_or(STORE_ERROR)?;
    fs::create_dir_all(directory).map_err(|_| STORE_ERROR)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory).map_err(|_| STORE_ERROR)?;
    temporary.write_all(&encrypted).map_err(|_| STORE_ERROR)?;
    temporary.as_file().sync_all().map_err(|_| STORE_ERROR)?;
    temporary.persist(path).map_err(|_| STORE_ERROR)?;
    Ok(())
}

fn load_grant(path: &Path) -> Result<Grant, String> {
    let mut plain = secure::transform(&read_limited(path, RECONNECT)?, false)?;
    let grant = serde_json::from_slice(&plain).map_err(|_| RECONNECT.to_string());
    plain.fill(0);
    grant
}

fn nonce() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| "无法生成 Google 授权请求，请稍后再试。")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn authorization_url(client: &DesktopClient, redirect: &str, state: &str, verifier: &str) -> Url {
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse(AUTHORIZE_URL).expect("Google authorization URL");
    url.query_pairs_mut().extend_pairs([
        ("client_id", client.client_id.as_str()),
        ("redirect_uri", redirect),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("access_type", "offline"),
        ("prompt", "consent select_account"),
        ("state", state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    url
}

fn callback(request: &[u8], host: &str, expected: &str) -> Option<Result<String, String>> {
    let mut lines = std::str::from_utf8(request).ok()?.split("\r\n");
    let mut first = lines.next()?.split_ascii_whitespace();
    if first.next()? != "GET" {
        return None;
    }
    let target = first.next()?;
    if !target.starts_with("/?")
        || !matches!(first.next()?, "HTTP/1.0" | "HTTP/1.1")
        || first.next().is_some()
    {
        return None;
    }
    let mut hosts = lines.take_while(|s| !s.is_empty()).filter_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("host").then(|| value.trim())
    });
    if hosts.next()? != host || hosts.next().is_some() {
        return None;
    }
    let url = Url::parse(&format!("http://{host}{target}")).ok()?;
    let mut code = None;
    let mut state = None;
    let mut denied = false;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "code" if code.is_none() => code = Some(value.into_owned()),
            "state" if state.is_none() => state = Some(value.into_owned()),
            "code" | "state" => return None,
            "error" => denied = true,
            "iss" if value != "https://accounts.google.com" => return None,
            _ => {}
        }
    }
    if state.as_deref()? != expected {
        return None;
    }
    if denied {
        return Some(Err(DENIED.into()));
    }
    code.filter(|v| !v.is_empty()).map(Ok)
}

async fn receive(
    stream: &mut TcpStream,
    host: &str,
    state: &str,
) -> Option<Result<String, String>> {
    let mut buffer = vec![0; 16 * 1024];
    let mut size = 0;
    while size < buffer.len() {
        let n = stream.read(&mut buffer[size..]).await.ok()?;
        if n == 0 {
            break;
        }
        size += n;
        if buffer[..size].windows(4).any(|s| s == b"\r\n\r\n") {
            return callback(&buffer[..size], host, state);
        }
    }
    None
}

async fn wait_for_code(listener: TcpListener, host: &str, state: &str) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|_| CALLBACK_ERROR)?;
        let result = timeout(Duration::from_secs(3), receive(&mut stream, host, state))
            .await
            .ok()
            .flatten();
        let (status, message) = match &result {
            Some(Ok(_)) => (
                "200 OK",
                "已收到 Google 的回复。请关闭此页，返回 Cap Local 查看连接结果。",
            ),
            Some(Err(_)) => ("200 OK", DENIED),
            None => ("400 Bad Request", "未找到有效的授权请求。"),
        };
        let body = format!(
            "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>Cap Local · Google Drive</title><h1>Cap Local</h1><p>{message}</p></html>"
        );
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        if let Some(result) = result {
            return result;
        }
    }
}

async fn exchange<'a>(
    client: &'a DesktopClient,
    mut fields: Vec<(&'a str, &'a str)>,
) -> Result<Token, String> {
    fields.push(("client_id", client.client_id.as_str()));
    if let Some(secret) = client.client_secret.as_deref() {
        fields.push(("client_secret", secret));
    }
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| NETWORK_ERROR)?
        .post(TOKEN_URL)
        .form(&fields)
        .send()
        .await
        .map_err(|_| NETWORK_ERROR)?;
    if !response.status().is_success() {
        let details = response
            .json::<serde_json::Value>()
            .await
            .unwrap_or_default();
        return Err(match details["error"].as_str() {
            Some("invalid_grant") => RECONNECT,
            Some("invalid_client" | "unauthorized_client") => CLIENT_ERROR,
            Some("access_denied") => DENIED,
            _ => NETWORK_ERROR,
        }
        .into());
    }
    let token = response.json::<Token>().await.map_err(|_| INVALID_TOKEN)?;
    if token.access_token.is_empty()
        || !token.token_type.eq_ignore_ascii_case("Bearer")
        || token.expires_in == 0
        || token
            .scope
            .as_deref()
            .is_some_and(|s| !s.split_ascii_whitespace().any(|v| v == SCOPE))
    {
        return Err(INVALID_TOKEN.into());
    }
    Ok(token)
}

fn cache_entry(token: &Token) -> CachedToken {
    let lifetime = Duration::from_secs(token.expires_in.clamp(1, 86_400).saturating_sub(90));
    Some((token.access_token.clone(), Instant::now() + lifetime))
}

pub(crate) async fn authorize(path: PathBuf) -> Result<(), String> {
    let _login = AUTHORIZING
        .try_lock()
        .map_err(|_| "请先完成正在进行的 Google 授权。")?;
    let started = generation();
    let client =
        tokio::task::spawn_blocking(move || parse_client(&read_limited(&path, CLIENT_ERROR)?))
            .await
            .map_err(|_| CLIENT_ERROR)??;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| CALLBACK_ERROR)?;
    let host = listener
        .local_addr()
        .map_err(|_| CALLBACK_ERROR)?
        .to_string();
    let redirect = format!("http://{host}");
    let verifier = nonce()?;
    let state = nonce()?;
    let url = authorization_url(&client, &redirect, &state, &verifier);
    secure::open_browser(url.as_str())?;
    let code = timeout(
        Duration::from_secs(300),
        wait_for_code(listener, &host, &state),
    )
    .await
    .map_err(|_| "Google 授权已超时，请重新连接。")??;
    let mut token = exchange(
        &client,
        vec![
            ("code", &code),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
        ],
    )
    .await?;
    let refresh_token = token
        .refresh_token
        .take()
        .filter(|s| !s.is_empty())
        .ok_or(INVALID_TOKEN)?;
    let cache = session();
    if generation() != started {
        return Err(INTERRUPTED.into());
    }
    save_grant(
        &grant_path(),
        &Grant {
            client,
            refresh_token,
        },
    )?;
    change_account(cache, cache_entry(&token));
    Ok(())
}

pub(crate) async fn access_token() -> Result<String, String> {
    access(false).await
}

pub(crate) async fn refresh_access_token() -> Result<String, String> {
    access(true).await
}

async fn access(force: bool) -> Result<String, String> {
    let _refresh = REFRESHING.lock().await;
    let (started, mut grant) = {
        let mut current = session();
        if !force
            && let Some((token, until)) = &*current
            && Instant::now() < *until
        {
            return Ok(token.clone());
        }
        *current = None;
        (generation(), load_grant(&grant_path())?)
    };
    let result = exchange(
        &grant.client,
        vec![
            ("refresh_token", &grant.refresh_token),
            ("grant_type", "refresh_token"),
        ],
    )
    .await;
    let mut cache = session();
    if generation() != started {
        return Err(INTERRUPTED.into());
    }
    let mut token = result?;
    if let Some(refresh) = token.refresh_token.take().filter(|s| !s.is_empty())
        && refresh != grant.refresh_token
    {
        grant.refresh_token = refresh;
        save_grant(&grant_path(), &grant)?;
    }
    *cache = cache_entry(&token);
    Ok(token.access_token)
}

#[cfg(windows)]
mod secure {
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
    };
    use windows_sys::{
        Win32::{
            Foundation::LocalFree,
            UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        },
        w,
    };

    #[repr(C)]
    struct Blob {
        length: u32,
        data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            data: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }

    pub(super) fn transform(bytes: &[u8], protect: bool) -> Result<Vec<u8>, String> {
        const CRYPTPROTECT_UI_FORBIDDEN: u32 = 1;
        let message = if protect {
            super::STORE_ERROR
        } else {
            super::RECONNECT
        };
        let input = Blob {
            length: bytes.len().try_into().map_err(|_| message)?,
            data: bytes.as_ptr().cast_mut(),
        };
        let mut output = Blob {
            length: 0,
            data: null_mut(),
        };
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &input,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 || output.data.is_null() {
            return Err(message.into());
        }
        let data = unsafe { std::slice::from_raw_parts_mut(output.data, output.length as usize) };
        let result = data.to_vec();
        if !protect {
            for byte in data {
                unsafe { std::ptr::write_volatile(byte, 0) };
            }
        }
        unsafe { LocalFree(output.data.cast()) };
        Ok(result)
    }

    pub(super) fn open_browser(url: &str) -> Result<(), String> {
        let wide: Vec<u16> = url.encode_utf16().chain([0]).collect();
        let handle = unsafe {
            ShellExecuteW(
                null_mut(),
                w!("open"),
                wide.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if handle as isize <= 32 {
            return Err("无法打开系统浏览器，请设置默认浏览器后重试。".into());
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod secure {
    pub(super) fn open_browser(_: &str) -> Result<(), String> {
        Err("本版本的 Google Drive 授权仅支持 Windows。".into())
    }
    pub(super) fn transform(_: &[u8], _: bool) -> Result<Vec<u8>, String> {
        Err("本版本的 Google Drive 授权仅支持 Windows。".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_client() -> DesktopClient {
        parse_client(br#"{"installed":{"client_id":"123-abc.apps.googleusercontent.com","client_secret":"fixture-secret","token_uri":"https://example.invalid"}}"#).unwrap()
    }

    #[test]
    fn desktop_client_uses_google_with_pkce_and_per_file_scope() {
        assert!(
            parse_client(br#"{"web":{"client_id":"123.apps.googleusercontent.com"}}"#).is_err()
        );
        assert!(parse_client(br#"{"installed":{"client_id":"example.invalid"}}"#).is_err());
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let redirect = "http://127.0.0.1:34567";
        let url = authorization_url(&test_client(), redirect, "test-state", verifier);
        assert_eq!(url.host_str(), Some("accounts.google.com"));
        assert!(!url.as_str().contains("fixture-secret"));
        assert!(!url.as_str().contains(verifier));
        let fields = url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            fields["scope"],
            "https://www.googleapis.com/auth/drive.file"
        );
        assert_eq!(fields["redirect_uri"], redirect);
        assert_eq!(fields["state"], "test-state");
        assert_eq!(fields["access_type"], "offline");
        assert_eq!(fields["code_challenge_method"], "S256");
        assert_eq!(
            fields["code_challenge"],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn callback_rejects_unrelated_or_ambiguous_requests() {
        let host = "127.0.0.1:12345";
        let receive = |query: &str, addr: &str| {
            let request = format!("GET /?{query} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
            callback(request.as_bytes(), host, "stable")
        };
        assert_eq!(
            receive("state=stable&error=access_denied", host),
            Some(Err(DENIED.into()))
        );
        assert_eq!(
            receive("state=stable&code=abc%2Bxy", host),
            Some(Ok("abc+xy".into()))
        );
        assert!(receive("state=stable&code=abc", "example.invalid").is_none());
        for query in [
            "code=abc",
            "state=wrong&code=abc",
            "state=wrong&error=access_denied",
            "state=stable&code=abc&code=xyz",
            "state=stable&code=abc&state=stable",
            "state=stable&code=abc&iss=https://example.invalid",
        ] {
            assert!(receive(query, host).is_none());
        }
    }

    #[test]
    fn loopback_accepts_matching_callback_after_unrelated_request() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            timeout(Duration::from_secs(5), async {
                let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
                let addr = listener.local_addr().unwrap();
                let waiting = tokio::spawn(async move {
                    wait_for_code(listener, &addr.to_string(), "valid").await
                });
                for (state, status) in [("ignored", "400"), ("valid", "200")] {
                    let mut stream = TcpStream::connect(addr).await.unwrap();
                    let request = format!("GET /?state={state}&code=synthetic-code HTTP/1.1\r\nHost: {addr}\r\n\r\n");
                    stream.write_all(request.as_bytes()).await.unwrap();
                    let mut response = String::new();
                    stream.read_to_string(&mut response).await.unwrap();
                    assert!(response.starts_with(&format!("HTTP/1.1 {status}")));
                    assert!(!response.contains("synthetic-code"));
                }
                assert_eq!(waiting.await.unwrap().unwrap(), "synthetic-code");
            }).await.unwrap();
        });
    }

    #[cfg(windows)]
    #[test]
    fn windows_grant_is_encrypted_replaceable_and_rejects_invalid_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.dpapi");
        let mut grant = Grant {
            client: test_client(),
            refresh_token: "synthetic-refresh-token".into(),
        };
        save_grant(&path, &grant).unwrap();
        let encrypted = fs::read(&path).unwrap();
        for fixture in [
            "fixture-secret",
            "synthetic-refresh-token",
            "123-abc.apps.googleusercontent.com",
        ] {
            assert!(
                !encrypted
                    .windows(fixture.len())
                    .any(|b| b == fixture.as_bytes())
            );
        }
        let loaded = load_grant(&path).unwrap();
        assert_eq!(loaded.refresh_token, grant.refresh_token);
        assert_eq!(loaded.client.client_secret, grant.client.client_secret);
        grant.refresh_token = "synthetic-replacement".into();
        save_grant(&path, &grant).unwrap();
        assert_eq!(
            load_grant(&path).unwrap().refresh_token,
            grant.refresh_token
        );
        fs::write(&path, b"invalid").unwrap();
        assert!(load_grant(&path).is_err());
    }

    #[test]
    fn authorization_and_refresh_can_run_on_upload_workers() {
        fn assert_send<T: Send>(_: T) {}
        assert_send(authorize(PathBuf::new()));
        assert_send(access_token());
        assert_send(refresh_access_token());
    }
}
