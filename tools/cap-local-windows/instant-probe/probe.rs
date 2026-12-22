use cap_enc_ffmpeg::segmented_stream::{SegmentCompletedEvent, SegmentMediaType};
use std::{
    fs,
    path::Path,
    sync::{atomic::AtomicBool, mpsc},
    thread,
    time::Duration,
};
#[path = "../cap/apps/desktop-gpui/src/recording/instant_drive/mux.rs"]
mod mux;
fn main() {
    ffmpeg::init().unwrap();
    let audio = std::env::args().nth(1).as_deref() == Some("audio");
    let out = Path::new(if audio { "av.mp4" } else { "silent.mp4" });
    let (tx, rx) = mpsc::channel();
    let job = thread::spawn(move || mux::run(rx, audio, out, &AtomicBool::new(false)));
    let mut previous = Vec::new();
    for index in 1..=5 {
        for (kind, dir) in [
            (SegmentMediaType::Video, "video"),
            (SegmentMediaType::Audio, "audio"),
        ] {
            if !audio && dir == "audio" {
                continue;
            }
            let path = Path::new(dir).join(format!("segment_{:03}.m4s", index));
            let file_size = fs::metadata(&path).unwrap().len();
            tx.send(SegmentCompletedEvent {
                path,
                index,
                file_size,
                duration: 2.,
                media_type: kind,
                is_init: false,
            })
            .unwrap();
        }
        thread::sleep(Duration::from_millis(250));
        if job.is_finished() {
            job.join().unwrap().unwrap();
            panic!();
        }
        let current = fs::read(out).unwrap();
        assert!(current.starts_with(&previous));
        println!("{}: {} bytes (prefix verified)", index, current.len());
        if index == 3 {
            assert!(current.len() > 262144);
            fs::write("prefix.mp4", &current).unwrap();
        }
        previous = current;
    }
    drop(tx);
    job.join().unwrap().unwrap();
    let current = fs::read(out).unwrap();
    assert!(current.starts_with(&previous));
    println!("finished {} bytes (prefix verified)", current.len());
    for count in [4, 5] {
        let (tx, rx) = mpsc::channel();
        for index in 1..=count {
            let path = Path::new("video").join(format!("segment_{:03}.m4s", index));
            let file_size = fs::metadata(&path).unwrap().len();
            tx.send(SegmentCompletedEvent {
                path,
                index,
                file_size,
                duration: 2.,
                media_type: SegmentMediaType::Video,
                is_init: false,
            })
            .unwrap();
        }
        let result = mux::run(rx, false, Path::new("drained.mp4"), &AtomicBool::new(true));
        if count == 5 {
            result.unwrap();
            println!("Stop with queued tail and sender still open: drained");
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("Missing or changed")
            );
            println!("Omitted final segment: detected");
        }
    }
}
