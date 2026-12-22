use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use crate::store;

const SECTION: &str = "local_google_drive";
const DEFAULT_FOLDER: &str = r"G:\My Drive\Cap";

fn custom_folder() -> Option<PathBuf> {
    store::store_section(SECTION)
        .get("folder")
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
}

pub(crate) fn folder() -> PathBuf {
    custom_folder().unwrap_or_else(|| DEFAULT_FOLDER.into())
}

pub(crate) fn is_custom() -> bool {
    custom_folder().is_some()
}

pub(crate) fn set_folder(path: Option<&Path>) -> Result<(), String> {
    if let Some(path) = path
        && (!path.is_absolute() || !path.is_dir() || path.to_str().is_none())
    {
        return Err("无法访问所选位置，请选择已有的同步文件夹。".into());
    }
    if !store::set_store_setting(SECTION, "folder", serde_json::json!(path)) {
        return Err("无法保存文件夹设置，请重试。".into());
    }
    Ok(())
}

#[cfg(windows)]
fn default_drive_available() -> bool {
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    let root: Vec<_> = "G:\\\0".encode_utf16().collect();
    let mut label = [0u16; 261];
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        )
    };
    ok != 0 && String::from_utf16_lossy(&label).trim_end_matches('\0') == "Google Drive"
}

#[cfg(not(windows))]
fn default_drive_available() -> bool {
    false
}

fn validate(folder: &Path) -> Result<(), String> {
    if folder == Path::new(DEFAULT_FOLDER) {
        if !default_drive_available() || !Path::new(r"G:\My Drive").is_dir() {
            return Err(
                "未找到 G 盘上的 Google Drive。请启动桌面版，或在设置中选择同步文件夹。".into(),
            );
        }
        if !folder.try_exists().map_err(save_error)? {
            return Ok(());
        }
    }
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("同步文件夹不可用。请在「设置 → Google Drive」中重新选择文件夹。".into());
    }
    Ok(())
}

pub(crate) struct Export {
    directory: tempfile::TempDir,
    destination: Destination,
    name: String,
    extension: &'static str,
}

pub(crate) enum Target {
    Folder(PathBuf),
    Direct,
}

enum Destination {
    Folder(PathBuf),
    Direct(crate::drive_api::Client),
}

pub(crate) enum Saved {
    Local(PathBuf),
    Cloud(crate::drive_api::Uploaded),
}

impl Export {
    pub(crate) fn prepare(
        destination: Target,
        name: String,
        extension: &'static str,
    ) -> Result<Self, String> {
        let destination = match destination {
            Target::Folder(folder) => {
                validate(&folder)?;
                Destination::Folder(folder)
            }
            Target::Direct => Destination::Direct(crate::drive_api::Client::connect()?),
        };
        let directory = tempfile::Builder::new()
            .prefix("drive-export-")
            .tempdir_in(store::app_data_dir())
            .map_err(|e| format!("无法创建本机导出缓存。{e}"))?;
        Ok(Self {
            directory,
            destination,
            name,
            extension,
        })
    }

    pub(crate) fn render_path(&self) -> PathBuf {
        self.directory
            .path()
            .join(format!("render.{}", self.extension))
    }

    pub(crate) async fn save(
        self,
        rendered: PathBuf,
        cancel: std::sync::Arc<AtomicBool>,
        progress: impl FnMut(u32) + Send + 'static,
    ) -> Result<Saved, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("Export cancelled".into());
        }
        let folder = match self.destination {
            Destination::Direct(client) => {
                return crate::drive_stream::manual_upload(
                    client,
                    &rendered,
                    &self.name,
                    self.extension,
                    &cancel,
                    progress,
                )
                .await
                .map(Saved::Cloud);
            }
            Destination::Folder(folder) => folder,
        };
        tokio::task::spawn_blocking(move || {
            let _directory = self.directory;
            validate(&folder)?;
            if folder == Path::new(DEFAULT_FOLDER)
                && let Err(error) = fs::create_dir(&folder)
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(save_error(error));
            }
            copy_complete(
                &rendered,
                &folder,
                &self.name,
                self.extension,
                &cancel,
                progress,
            )
            .map(Saved::Local)
            .map_err(save_error)
        })
        .await
        .map_err(|_| "保存任务意外结束。".to_owned())?
    }
}

fn save_error(error: io::Error) -> String {
    format!("无法写入 Google Drive 文件夹。请检查同步状态、空间和写入权限。{error}")
}

fn copy_complete(
    source: &Path,
    folder: &Path,
    stem: &str,
    extension: &str,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u32),
) -> io::Result<PathBuf> {
    let mut input = File::open(source)?;
    let size = input.metadata()?.len();
    if size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "导出文件为空。",
        ));
    }
    let mut stage = tempfile::Builder::new()
        .prefix(".cap-")
        .suffix(".tmp")
        .tempfile_in(folder)?;
    let mut buffer = vec![0; 1024 * 1024];
    let mut written = 0u64;
    let mut reported = 0;
    let check_cancel = || {
        if cancel.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Export cancelled",
            ))
        } else {
            Ok(())
        }
    };
    loop {
        check_cancel()?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        stage.write_all(&buffer[..n])?;
        written += n as u64;
        let percent = (written.saturating_mul(100) / size).min(99) as u32;
        if percent > reported {
            reported = percent;
            progress(percent);
        }
    }
    if written != size {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "导出文件大小发生变化。",
        ));
    }
    stage.flush()?;
    let mut temporary = stage.into_temp_path();
    for number in 0..10_000 {
        check_cancel()?;
        let name = if number == 0 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} ({number}).{extension}")
        };
        let output = folder.join(name);
        match temporary.persist_noclobber(&output) {
            Ok(()) => return Ok(output),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => temporary = e.path,
            Err(e) => return Err(e.error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "同名文件过多，请修改录制名称。",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_recordings_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("input");
        let existing = dir.path().join("录屏 1.mp4");
        fs::write(&src, b"new").unwrap();
        fs::write(&existing, b"old").unwrap();
        let dest = copy_complete(
            &src,
            dir.path(),
            "录屏 1",
            "mp4",
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        assert_eq!(dest, dir.path().join("录屏 1 (1).mp4"));
        assert_eq!(fs::read(dest).unwrap(), b"new");
        assert_eq!(fs::read(existing).unwrap(), b"old");
    }

    #[test]
    fn cancellation_drops_incomplete_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("input");
        fs::write(&src, vec![4u8; 2_500_000]).unwrap();
        let cancel = AtomicBool::new(false);
        let result = copy_complete(&src, dir.path(), "Cap", "gif", &cancel, |_| {
            cancel.store(true, Ordering::Release)
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn missing_custom_folder_is_not_recreated() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("unmounted");
        assert!(validate(&missing).is_err());
        assert!(!missing.exists());
    }
}
