use std::{
    fs::File,
    io::copy,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use cap_enc_ffmpeg::segmented_stream::{SegmentCompletedEvent as Segment, SegmentMediaType};
use ffmpeg::format;

fn track(event: &Segment) -> usize {
    match event.media_type {
        SegmentMediaType::Video => 0,
        SegmentMediaType::Audio => 1,
    }
}

fn open_fragment(event: &Segment, scratch: &Path) -> Result<format::context::Input> {
    let init = event.path.with_file_name("init.mp4");
    {
        let mut file = File::create(scratch)?;
        copy(&mut File::open(init)?, &mut file)?;
        let size = copy(&mut File::open(&event.path)?, &mut file)?;
        ensure!(
            size != 0 && size == event.file_size,
            "Incomplete recording segment"
        );
    }
    Ok(format::input(scratch)?)
}

fn begin(
    output: &Path,
    scratch: &Path,
    first: &[Segment],
    tracks: usize,
) -> Result<format::context::Output> {
    let mut out = format::output(output)?;
    for index in 0..tracks {
        let event = first
            .iter()
            .find(|event| track(event) == index)
            .context("Missing input track")?;
        let source = open_fragment(event, scratch)?;
        let input = source.stream(0).context("Missing recording stream")?;
        let mut target = out.add_stream(None)?;
        target.set_parameters(input.parameters());
        target.set_time_base(input.time_base());
    }
    let mut options = ffmpeg::Dictionary::new();
    options.set("movflags", "empty_moov+frag_keyframe+default_base_moof");
    options.set("frag_duration", "1000000");
    options.set("flush_packets", "1");
    out.write_header_with(options)?;
    Ok(out)
}

#[derive(Default)]
struct Track {
    directory: Option<PathBuf>,
    sizes: Vec<u64>,
    last_dts: Option<i64>,
}

impl Track {
    fn verify(&self) -> Result<()> {
        let directory = self.directory.as_ref().context("Missing recording track")?;
        let mut files = 0;
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            ensure!(!name.ends_with(".m4s.tmp"), "Unfinished recording fragment");
            if !name.ends_with(".m4s") {
                continue;
            }
            let index = name
                .strip_prefix("segment_")
                .and_then(|name| name.strip_suffix(".m4s"))
                .and_then(|number| number.parse::<usize>().ok())
                .and_then(|number| number.checked_sub(1))
                .context("Unexpected recording fragment")?;
            ensure!(
                self.sizes.get(index).copied() == Some(entry.metadata()?.len()),
                "Missing or changed recording fragment"
            );
            files += 1;
        }
        ensure!(
            files == self.sizes.len(),
            "Recording fragment count changed"
        );
        Ok(())
    }

    fn append(
        &mut self,
        event: &Segment,
        scratch: &Path,
        out: &mut format::context::Output,
    ) -> Result<()> {
        let parent = event.path.parent().context("Missing recording directory")?;
        let directory = self.directory.get_or_insert_with(|| parent.to_path_buf());
        ensure!(
            event.index as usize == self.sizes.len() + 1
                && event.path == directory.join(format!("segment_{:03}.m4s", event.index)),
            "Unexpected recording segment order or path"
        );
        let index = track(event);
        let mut source = open_fragment(event, scratch)?;
        let from = source
            .stream(0)
            .context("Missing recording stream")?
            .time_base();
        let to = out
            .stream(index)
            .context("Missing output track")?
            .time_base();
        let mut empty = true;
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match packet.read(&mut source) {
                Ok(()) => (),
                Err(ffmpeg::Error::Eof) => break,
                Err(error) => return Err(error.into()),
            }
            ensure!(
                packet.stream() == 0 && !packet.is_corrupt(),
                "Damaged recording packet"
            );
            packet.rescale_ts(from, to);
            let dts = packet.dts().context("Recording timestamp missing")?;
            ensure!(
                self.last_dts.is_none_or(|last| last < dts),
                "Recording timestamp discontinuity"
            );
            self.last_dts = Some(dts);
            packet.set_stream(index);
            packet.set_position(-1);
            packet.write_interleaved(out)?;
            empty = false;
        }
        ensure!(!empty, "Empty recording segment");
        self.sizes.push(event.file_size);
        Ok(())
    }
}

pub(super) fn run(
    events: Receiver<Segment>,
    audio: bool,
    output: &Path,
    stopped: &AtomicBool,
) -> Result<()> {
    let scratch = output.with_extension("input.mp4");
    let mut tracks = [Track::default(), Track::default()];
    let mut pending = Vec::new();
    let mut out = None;
    let mut ready = [false, !audio];
    loop {
        let event = if stopped.load(Ordering::Acquire) {
            let Ok(event) = events.try_recv() else { break };
            event
        } else {
            match events.recv_timeout(Duration::from_millis(100)) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        };
        if event.is_init {
            continue;
        }
        let index = track(&event);
        if let Some(out) = &mut out {
            tracks[index].append(&event, &scratch, out)?;
        } else {
            ready[index] = true;
            pending.push(event);
            if ready == [true, true] {
                let mut target = begin(output, &scratch, &pending, 1 + usize::from(audio))?;
                for event in pending.drain(..) {
                    tracks[track(&event)].append(&event, &scratch, &mut target)?;
                }
                out = Some(target);
            }
        }
    }
    let mut out = out.context("Recording has no streamable fragments")?;
    tracks[0].verify()?;
    if audio {
        tracks[1].verify()?;
    }
    if let Err(error) = out.write_trailer() {
        ensure!(
            i32::from(error) >= 0,
            "Fragmented MP4 finalization failed ({})",
            i32::from(error)
        );
    }
    Ok(())
}
