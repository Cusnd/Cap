use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

mod drive_api {
    include!("test_api.rs");
    pub fn check_urls() {
        for u in [
            "https://www.googleapis.com/upload/drive/v3/files?upload_id=test",
            "https://drive.googleapis.com/upload/drive/v3/files",
        ] {
            assert!(valid_session(&Url::parse(u).unwrap()));
        }
        for u in [
            "https://example.com/upload/drive/v3/files",
            "http://www.googleapis.com/upload/drive/v3/files",
            "https://www.googleapis.com@evil.com/upload/drive/v3/files",
            "https://www.googleapis.com/drive/v3/files",
        ] {
            assert!(!valid_session(&Url::parse(u).unwrap()));
        }
        assert_eq!(received_offset(None).unwrap(), 0);
        assert_eq!(
            received_offset(Some(&header::HeaderValue::from_static("bytes=0-127"))).unwrap(),
            128
        );
        assert!(
            received_offset(Some(&header::HeaderValue::from_static(
                "bytes=0-18446744073709551615"
            )))
            .is_err()
        );
    }
}
mod drive_stream {
    include!("cap/apps/desktop-gpui/src/drive_stream.rs");
    pub fn check_chunks() {
        for n in [
            0,
            1,
            UNIT - 1,
            UNIT,
            UNIT + 1,
            3 * UNIT,
            MAX_CHUNK + 1,
            1 << 41,
        ] {
            let size = chunk_size(n, false);
            assert!(size == 0 || size < n);
            assert!(size <= MAX_CHUNK && size % UNIT == 0);
            assert_eq!(chunk_size(n, true), n.min(MAX_CHUNK));
        }
    }
}
mod drive_oauth {
    use super::*;
    pub static VERSION: AtomicU64 = AtomicU64::new(0);
    pub fn is_connected() -> bool {
        true
    }
    pub fn generation() -> u64 {
        VERSION.load(Ordering::SeqCst)
    }
    pub async fn access_token() -> Result<String, String> {
        Ok("fixture-only".into())
    }
    pub async fn refresh_access_token() -> Result<String, String> {
        Ok("fixture-refreshed".into())
    }
}
mod store {
    use super::*;
    static ANYONE: AtomicBool = AtomicBool::new(true);
    pub fn store_section(_: &str) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert(
            "instantAnyoneWithLink".into(),
            ANYONE.load(Ordering::SeqCst).into(),
        );
        m
    }
    pub fn set_store_setting(_: &str, _: &str, v: serde_json::Value) -> bool {
        ANYONE.store(v.as_bool().unwrap(), Ordering::SeqCst);
        true
    }
}
mod editor_export {
    pub fn export_file_name(stem: &str, ext: &str) -> String {
        format!("{stem}.{ext}")
    }
}
fn main() {
    let mode = std::env::args().nth(1).unwrap();
    let path = PathBuf::from(std::env::args().nth(2).unwrap());
    drive_api::check_urls();
    drive_stream::check_chunks();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            if mode == "manual" {
                let file = drive_stream::manual_upload(
                    drive_api::Client::connect().unwrap(),
                    &path,
                    "demo",
                    "mp4",
                    &AtomicBool::new(false),
                    |_| {},
                )
                .await
                .unwrap();
                assert_eq!(file.name, "demo.mp4");
                assert!(file.url.contains("drive.google.com"));
                return;
            }
            if mode == "private" {
                assert!(drive_stream::set_anyone_with_link(false));
            }
            let job = drive_stream::UploadPlan::capture()
                .unwrap()
                .start(path, "demo".to_owned());
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            if mode == "cancel" {
                drop(job);
                return;
            }
            if mode == "disconnect" {
                drive_oauth::VERSION.store(1, Ordering::SeqCst);
            }
            let result = job.finish().await;
            match mode.as_str() {
                "denied" => assert!(result.unwrap_err().contains("共享设置")),
                "corrupt" => assert!(result.unwrap_err().contains("校验未通过")),
                "disconnect" => assert!(result.unwrap_err().contains("授权已更改")),
                _ => assert_eq!(
                    result.unwrap(),
                    if mode == "private" {
                        "https://drive.google.com/file/d/synthetic_id/view"
                    } else {
                        "https://drive.google.com/file/d/synthetic_id/view?resourcekey=from-share"
                    }
                ),
            }
        })
}
