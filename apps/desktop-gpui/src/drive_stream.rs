use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    task::JoinHandle,
};

use crate::drive_api::{Client, Receipt, Uploaded};

const UNIT: u64 = 256 * 1024;
const MAX_CHUNK: u64 = 4 * 1024 * 1024;
const STORE: &str = "local_google_drive";
const PERMISSION: &str = "instantAnyoneWithLink";
const READ_ERROR: &str = "无法读取本机视频，上传未完成。";

pub(crate) fn anyone_with_link() -> bool {
    crate::store::store_section(STORE)
        .get(PERMISSION)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

pub(crate) fn set_anyone_with_link(value: bool) -> bool {
    crate::store::set_store_setting(STORE, PERMISSION, serde_json::Value::Bool(value))
}

pub(crate) struct LiveUpload {
    finished: Arc<AtomicBool>,
    job: JoinHandle<Result<String, String>>,
}

#[derive(Clone)]
pub(crate) struct UploadPlan {
    client: Client,
    share: bool,
}

impl UploadPlan {
    pub(crate) fn capture() -> Result<Self, String> {
        Ok(Self {
            client: Client::connect()?,
            share: anyone_with_link(),
        })
    }

    pub(crate) fn start(&self, path: PathBuf, title: String) -> LiveUpload {
        let finished = Arc::new(AtomicBool::new(false));
        let signal = finished.clone();
        let Self { client, share } = self.clone();
        let job = tokio::spawn(async move {
            let name =
                crate::editor_export::export_file_name(title.trim_end_matches(".mp4"), "mp4");
            upload(client, &path, &name, "video/mp4", &signal, share, |_| {}).await
        });
        LiveUpload { finished, job }
    }
}

impl LiveUpload {
    pub(crate) async fn finish(mut self) -> Result<String, String> {
        self.finished.store(true, Ordering::Release);
        (&mut self.job)
            .await
            .map_err(|_| "Google Drive 上传任务意外中断。")?
    }
}

impl Drop for LiveUpload {
    fn drop(&mut self) {
        self.job.abort();
    }
}

pub(crate) async fn manual_upload(
    client: Client,
    path: &Path,
    stem: &str,
    extension: &str,
    cancel: &AtomicBool,
    progress: impl FnMut(u32),
) -> Result<Uploaded, String> {
    let mime = match extension {
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "gif" => "image/gif",
        _ => return Err("不支持此文件类型。".into()),
    };
    let name = crate::editor_export::export_file_name(stem, extension);
    let finished = AtomicBool::new(true);
    let url = tokio::select! {
        result = upload(client,path,&name,mime,&finished,false,progress) => result?,
        () = async {
            while !cancel.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        } => return Err("Export cancelled".into())
    };
    Ok(Uploaded { name, url })
}

fn chunk_size(remaining: u64, done: bool) -> u64 {
    if done {
        remaining.min(MAX_CHUNK)
    } else {
        // Keep a tail so the last PUT can declare the length, even at a 256 KiB boundary.
        (remaining.saturating_sub(1) / UNIT * UNIT).min(MAX_CHUNK)
    }
}

async fn upload(
    client: Client,
    path: &Path,
    name: &str,
    mime: &str,
    finished: &AtomicBool,
    share: bool,
    mut progress: impl FnMut(u32),
) -> Result<String, String> {
    let mut session = None;
    let mut offset = 0;
    let mut hash = Sha256::new();
    let mut restarts = 0;
    let mut file: Option<tokio::fs::File> = None;
    loop {
        client.ensure_current()?;
        let done = finished.load(Ordering::Acquire);
        if file.is_none() {
            match tokio::fs::File::open(path).await {
                Ok(open) => file = Some(open),
                Err(_) if !done => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
                Err(_) => return Err(READ_ERROR.into()),
            }
        }
        let input = file.as_mut().ok_or(READ_ERROR)?;
        let size = input.metadata().await.map_err(|_| READ_ERROR)?.len();
        if size < offset || (done && size == offset) {
            return Err(READ_ERROR.into());
        }
        let length = chunk_size(size - offset, done);
        if length == 0 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        if session.is_none() {
            session = Some(client.begin(name, mime).await?);
        }
        let mut data = vec![0; length as usize];
        input
            .seek(SeekFrom::Start(offset))
            .await
            .map_err(|_| READ_ERROR)?;
        input.read_exact(&mut data).await.map_err(|_| READ_ERROR)?;
        let response = client
            .chunk(
                session.as_ref().ok_or(READ_ERROR)?,
                offset,
                &data,
                done.then_some(size),
                mime,
            )
            .await?;
        match response {
            Receipt::Expired if restarts < 2 => {
                restarts += 1;
                hash = Sha256::new();
                offset = 0;
                session = None;
                progress(0);
            }
            Receipt::Expired => return Err("Google Drive 上传会话失效，请稍后重试。".into()),
            Receipt::Offset(accepted) => {
                if accepted <= offset || accepted > offset + length {
                    return Err("云端返回的上传进度无效。".into());
                }
                hash.update(&data[..(accepted - offset) as usize]);
                offset = accepted;
                progress((offset.saturating_mul(100) / size).min(98) as u32);
            }
            Receipt::Complete(value) => {
                if !done || offset + length != size {
                    return Err("视频尚未录完，云端会话已结束。".into());
                }
                hash.update(&data);
                progress(99);
                return client
                    .verify_and_share(value, size, &format!("{:x}", hash.finalize()), share)
                    .await;
            }
        }
    }
}
