mod mux;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
};

use anyhow::Context;
use cap_enc_ffmpeg::segmented_stream::SegmentCompletedEvent;
use cap_project::{
    InstantRecordingMeta, Platform, ProjectConfiguration, RecordingMeta, RecordingMetaInner,
};
use tokio::{sync::watch, task::JoinHandle};

use crate::{
    drive_stream::{LiveUpload, UploadPlan},
    library::RecordingInProgress,
};

type Outcome = Option<Result<String, String>>;

pub(super) struct Live {
    title: String,
    plan: UploadPlan,
    stream: Option<Stream>,
    outcome: watch::Sender<Outcome>,
}

struct Stream {
    upload: Option<LiveUpload>,
    worker: JoinHandle<anyhow::Result<()>>,
    stopped: Arc<AtomicBool>,
    _folder: Arc<tempfile::TempDir>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

pub(super) fn save_metadata(project: &Path, state: InstantRecordingMeta) -> anyhow::Result<()> {
    let complete = matches!(state, InstantRecordingMeta::Complete { .. });
    super::save_instant_metadata(&RecordingMeta {
        platform: Some(Platform::default()),
        project_path: project.to_owned(),
        pretty_name: super::project_pretty_name(project),
        sharing: None,
        inner: RecordingMetaInner::Instant(state),
        upload: None,
    })?;
    if complete {
        ProjectConfiguration::default()
            .write(project)
            .map_err(|error| anyhow::anyhow!("保存极速录制配置失败：{error}"))?;
    }
    Ok(())
}

impl Live {
    pub(super) fn start(
        project: &Path,
        events: Option<Receiver<SegmentCompletedEvent>>,
        audio: bool,
        plan: UploadPlan,
    ) -> anyhow::Result<Self> {
        save_metadata(
            project,
            InstantRecordingMeta::InProgress { recording: true },
        )?;
        let title = super::project_pretty_name(project);
        let stream = if let Some(events) = events {
            let folder = Arc::new(
                tempfile::Builder::new()
                    .prefix("cap-instant-")
                    .tempdir()
                    .context("无法创建极速录制临时目录")?,
            );
            let upload = plan.start(folder.path().join("stream.mp4"), title.clone());
            let stopped = Arc::new(AtomicBool::new(false));
            let done = stopped.clone();
            let working = folder.clone();
            let worker = tokio::task::spawn_blocking(move || {
                mux::run(events, audio, &working.path().join("stream.mp4"), &done)
            });
            Some(Stream {
                upload: Some(upload),
                worker,
                stopped,
                _folder: folder,
            })
        } else {
            None
        };
        Ok(Self {
            title,
            plan,
            stream,
            outcome: watch::channel(None).0,
        })
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<Outcome> {
        self.outcome.subscribe()
    }

    pub(super) async fn drain(&mut self) {
        if let Some(stream) = &mut self.stream {
            stream.stopped.store(true, Ordering::Release);
            let muxed = (&mut stream.worker)
                .await
                .context("Drive stream worker")
                .and_then(|result| result);
            if let Err(error) = muxed {
                tracing::warn!(%error, "Cannot use live fragments; uploading the finalized local file");
                self.stream = None;
            }
        }
    }

    pub(super) fn publish(mut self, output: PathBuf, guard: Arc<RecordingInProgress>) {
        tokio::spawn(async move {
            let upload = self
                .stream
                .as_mut()
                .and_then(|stream| stream.upload.take())
                .unwrap_or_else(|| self.plan.start(output, self.title));
            let result = upload.finish().await;
            drop(self.stream);
            drop(guard);
            self.outcome.send_replace(Some(result));
        });
    }
}
