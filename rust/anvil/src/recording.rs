//! Bounded framebuffer delivery to an encoder owned by a worker thread.
use crate::{
    capture::{Frame, Media},
    state::Backend,
    AnvilState,
};
use smithay::reexports::calloop::channel::{channel, Event};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 30);
const REPLAY_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingAction {
    Manual,
    Replay,
    SaveRecent,
}

#[derive(Debug)]
pub(crate) enum Update {
    State(bool, bool),
    Saved(PathBuf),
    Error(String),
    Media(Vec<Media>),
}

enum Request {
    Toggle(RecordingAction, String),
    Stop,
    Finish,
}

#[derive(Debug, Default)]
pub(crate) struct Recording {
    requests: Option<Sender<Request>>,
    frames: Option<SyncSender<Frame>>,
    active: Arc<AtomicBool>,
    next: Option<Instant>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Recording {
    pub(crate) fn toggle(&mut self, action: RecordingAction, group: String) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(Request::Toggle(action, group));
        }
    }
    pub(crate) fn cancel(&mut self) {
        self.active.store(false, Ordering::Relaxed);
        if let Some(requests) = &self.requests {
            let _ = requests.send(Request::Finish);
        }
    }

    pub(crate) fn due(&self) -> bool {
        self.active.load(Ordering::Relaxed) && self.next.is_none_or(|next| Instant::now() >= next)
    }
    pub(crate) fn frame(&mut self, frame: Frame) {
        self.next = Some(Instant::now() + INTERVAL);
        if let Some(frames) = &self.frames {
            let _ = frames.try_send(frame);
        }
    }
    pub(crate) fn backoff(&mut self) {
        self.next = Some(Instant::now() + Duration::from_millis(67));
    }
}
impl Drop for Recording {
    fn drop(&mut self) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(Request::Stop);
        }
        self.frames.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(crate) fn install<B: Backend + 'static>(state: &mut AnvilState<B>) {
    let (updates, receive) = channel();
    if state
        .handle
        .insert_source(receive, |event, _, state| {
            if let Event::Msg(update) = event {
                match update {
                    Update::State(manual, replay) => state.home.recording_status(manual, replay),
                    Update::Saved(path) => state.home.media_saved(path),
                    Update::Error(error) => state.home.recording_error(error),
                    Update::Media(media) => state.home.update_media(media),
                }
            }
        })
        .is_err()
    {
        return;
    }
    let root = state.home.root.clone();
    let (requests, commands) = mpsc::channel();
    let (send, frames) = mpsc::sync_channel(1);
    let active = state.capture.recording.active.clone();
    state.capture.recording.requests = Some(requests);
    state.capture.recording.frames = Some(send);
    let worker = std::thread::spawn(move || {
        let emit = |update| {
            let _ = updates.send(update);
        };
        let mut encoder: Option<Encoder> = None;
        let mut last = None;
        let mut tick = Instant::now();
        let mut maintenance = Instant::now();
        loop {
            while let Ok(request) = commands.try_recv() {
                match request {
                    Request::Stop => {
                        if let Some(mut encoder) = encoder.take() {
                            let _ = encoder.finish();
                        }
                        active.store(false, Ordering::Relaxed);
                        return;
                    }
                    Request::Finish => {
                        if let Some(mut previous) = encoder.take() {
                            match previous.finish() {
                                Ok(Some(path)) => emit(Update::Saved(path)),
                                Err(error) => emit(Update::Error(error)),
                                _ => (),
                            }
                        }
                        last = None;
                        active.store(false, Ordering::Relaxed);
                        emit(Update::State(false, false));
                        emit(Update::Media(crate::capture::media_library(&root)));
                    }
                    Request::Toggle(RecordingAction::SaveRecent, _) => {
                        let result = encoder
                            .as_mut()
                            .ok_or_else(|| {
                                "Enable Replay Buffer before saving recent gameplay.".to_owned()
                            })
                            .and_then(Encoder::save_recent);
                        match result {
                            Ok(path) => emit(Update::Saved(path)),
                            Err(error) => emit(Update::Error(error)),
                        }
                        emit(Update::Media(crate::capture::media_library(&root)));
                    }
                    Request::Toggle(action, group) => {
                        let same = encoder.as_ref().is_some_and(|encoder| {
                            encoder.replay == (action == RecordingAction::Replay)
                        });
                        if let Some(mut previous) = encoder.take() {
                            match previous.finish() {
                                Ok(Some(path)) => emit(Update::Saved(path)),
                                Ok(None) => (),
                                Err(error) => emit(Update::Error(error)),
                            }
                            emit(Update::Media(crate::capture::media_library(&root)));
                        }
                        last = None;
                        while frames.try_recv().is_ok() {}
                        if !same {
                            match Encoder::new(&root, group, action == RecordingAction::Replay) {
                                Ok(next) => encoder = Some(next),
                                Err(error) => emit(Update::Error(error)),
                            }
                        }
                        active.store(encoder.is_some(), Ordering::Relaxed);
                        emit(Update::State(
                            encoder.as_ref().is_some_and(|e| !e.replay),
                            encoder.as_ref().is_some_and(|e| e.replay),
                        ));
                        tick = Instant::now();
                    }
                }
            }
            match frames.recv_timeout(Duration::from_millis(4)) {
                Ok(frame) => last = Some(frame),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
            let mut failed = false;
            if let (Some(encoder), Some(frame)) = (encoder.as_mut(), last.as_ref()) {
                if Instant::now() >= tick {
                    if let Err(error) = encoder.write(frame) {
                        emit(Update::Error(error));
                        failed = true;
                    }
                    tick += INTERVAL;
                    if tick + INTERVAL < Instant::now() {
                        tick = Instant::now() + INTERVAL;
                    }
                }
            }
            if failed {
                encoder = None;
                last = None;
                active.store(false, Ordering::Relaxed);
                emit(Update::State(false, false));
            }
            if maintenance.elapsed() >= Duration::from_secs(1) {
                if let Some(encoder) = encoder.as_mut().filter(|e| e.replay) {
                    encoder.prune();
                }
                maintenance = Instant::now();
            }
        }
        if let Some(mut encoder) = encoder {
            let _ = encoder.finish();
        }
        active.store(false, Ordering::Relaxed);
    });
    state.capture.recording.worker = Some(worker);
}

struct Encoder {
    root: PathBuf,
    group: String,
    replay: bool,
    dir: PathBuf,
    output: PathBuf,
    child: Option<Child>,
    input: Option<ChildStdin>,
    started: bool,
    size: Option<(u32, u32)>,
    x264: bool,
}
impl Encoder {
    fn new(root: &Path, group: String, replay: bool) -> Result<Self, String> {
        let encoders = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .map_err(|_| "Install FFmpeg to record gameplay.".to_owned())?;
        if !encoders.status.success() {
            return Err("Could not initialize FFmpeg.".into());
        }
        let x264 = String::from_utf8_lossy(&encoders.stdout).contains(" libx264 ");
        let dir = root.join("state/recordings").join(&group);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let stamp = chrono::Local::now()
            .format("%Y-%m-%d_%H-%M-%S-%f")
            .to_string();
        let dir = if replay {
            let ring = dir.join(format!(".replay-{stamp}"));
            fs::create_dir(&ring).map_err(|e| e.to_string())?;
            ring
        } else {
            dir
        };
        let output = dir.join(format!("{stamp}.mp4"));
        Ok(Self {
            root: root.to_owned(),
            group,
            replay,
            dir,
            output,
            child: None,
            input: None,
            started: false,
            size: None,
            x264,
        })
    }
    fn start(&mut self, frame: &Frame) -> Result<(), String> {
        let (width, height) = frame.size;
        let mut command = Command::new("ffmpeg");
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgba",
            "-video_size",
            &format!("{width}x{height}"),
            "-framerate",
            "30",
            "-i",
            "pipe:0",
        ]);
        // Record the monitor of the output selected when recording starts.
        let monitor = Command::new("pactl")
            .arg("get-default-sink")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|sink| format!("{}.monitor", sink.trim()));
        if let Some(monitor) = monitor.as_deref() {
            command.args([
                "-f",
                "pulse",
                "-i",
                monitor,
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
            ]);
        } else {
            command.args(["-an"]);
        }
        let filters = frame.filters();
        let filter = format!("{filters}scale=1280:720:force_original_aspect_ratio=decrease:force_divisible_by=2,pad=1280:720:(ow-iw)/2:(oh-ih)/2");
        command.args(["-vf", &filter]);
        if self.x264 {
            command.args([
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "24",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
            ]);
        } else {
            command.args(["-c:v", "mpeg4", "-q:v", "4"]);
        }
        command.args([
            "-threads",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-shortest",
            "-g",
            "60",
        ]);
        if self.replay {
            command
                .args([
                    "-f",
                    "segment",
                    "-segment_time",
                    "2",
                    "-reset_timestamps",
                    "1",
                    "-segment_list_size",
                    "16",
                    "-segment_list_type",
                    "csv",
                    "-segment_list",
                ])
                .arg(self.dir.join("segments.csv"))
                .arg(self.dir.join("part-%08d.mkv"));
        } else {
            command
                .args(["-movflags", "+faststart"])
                .arg(self.output.with_extension("part.mp4"));
        }
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("state/recording.log"))
            .map_err(|e| e.to_string())?;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .map_err(|e| e.to_string())?;
        self.input = child.stdin.take();
        self.child = Some(child);
        self.started = true;
        self.size = Some(frame.size);
        Ok(())
    }
    fn write(&mut self, frame: &Frame) -> Result<(), String> {
        if !self.started {
            self.start(frame)?;
        }
        if self.size != Some(frame.size) {
            return Err(
                "Recording stopped because the display size changed. Start a new recording.".into(),
            );
        }
        self.input
            .as_mut()
            .ok_or_else(|| "Recording encoder has stopped.".to_owned())?
            .write_all(&frame.bytes)
            .map_err(|e| format!("Recording encoder stopped: {e}. See state/recording.log."))
    }
    fn segments(&self) -> Vec<PathBuf> {
        fs::read_to_string(self.dir.join("segments.csv"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let file = line.split(',').next()?.trim_matches('"');
                let path = self.dir.join(Path::new(file).file_name()?);
                path.is_file().then_some(path)
            })
            .collect()
    }
    fn prune(&mut self) {
        let segments = self.segments();
        let latest = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "mkv"))
            .max();
        // The current segment is still being written and is absent from the CSV.
        for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "mkv")
                && Some(&path) != latest.as_ref()
                && !segments.contains(&path)
            {
                let _ = fs::remove_file(path);
            }
        }
        let mut total: u64 = segments
            .iter()
            .filter_map(|p| p.metadata().ok())
            .map(|m| m.len())
            .sum();
        for (index, path) in segments.iter().enumerate() {
            if segments.len() - index <= 15 && total <= REPLAY_BYTES {
                break;
            }
            if let Ok(meta) = path.metadata() {
                if fs::remove_file(path).is_ok() {
                    total = total.saturating_sub(meta.len());
                }
            }
        }
    }
    fn save_recent(&mut self) -> Result<PathBuf, String> {
        if !self.replay {
            return Err("Stop manual recording and enable Replay Buffer first.".into());
        }
        let segments = self.segments();
        if segments.is_empty() {
            return Err("The replay buffer is still filling. Try again in a few seconds.".into());
        }
        let list = self.dir.join("save.ffconcat");
        let mut text = "ffconcat version 1.0\n".to_owned();
        // Encoder-generated basenames have no quoting or path separators.
        for path in segments {
            text.push_str(&format!(
                "file '{}'\n",
                path.file_name().unwrap().to_string_lossy()
            ));
        }
        fs::write(&list, text).map_err(|e| e.to_string())?;
        let path = self
            .root
            .join("state/recordings")
            .join(&self.group)
            .join(format!(
                "{}-replay.mp4",
                chrono::Local::now().format("%Y-%m-%d_%H-%M-%S-%f")
            ));
        let result = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "concat",
                "-safe",
                "1",
                "-i",
            ])
            .arg(&list)
            .args(["-c", "copy", "-movflags", "+faststart"])
            .arg(path.with_extension("part.mp4"))
            .output()
            .map_err(|e| e.to_string())?;
        if !result.status.success() {
            return Err(format!(
                "Could not save replay: {}",
                String::from_utf8_lossy(&result.stderr)
            ));
        }
        fs::rename(path.with_extension("part.mp4"), &path).map_err(|e| e.to_string())?;
        thumbnail(&path);
        Ok(path)
    }
    fn finish(&mut self) -> Result<Option<PathBuf>, String> {
        self.input.take();
        let Some(mut child) = self.child.take() else {
            return Ok(None);
        };
        // Closing the video input lets FFmpeg flush and finalize the container.
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(
                    "Recording finalization timed out. The partial file is in state/recordings."
                        .into(),
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        if self.replay {
            let _ = fs::remove_dir_all(&self.dir);
            return Ok(None);
        }
        if !result.success() {
            return Err("Could not finalize recording. See state/recording.log.".into());
        }
        fs::rename(self.output.with_extension("part.mp4"), &self.output)
            .map_err(|e| e.to_string())?;
        thumbnail(&self.output);
        Ok(Some(self.output.clone()))
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        self.input.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if self.replay {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}
fn thumbnail(path: &Path) {
    let _ = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", "scale=640:-2"])
        .arg(path.with_extension("jpg"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::utils::Transform;
    #[test]
    fn encodes_manual_video_and_finalizes_recent_gameplay() {
        let root = std::env::temp_dir().join(format!("ps5-wc-record-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let mut frame = Frame {
            bytes: vec![0; 160 * 90 * 4],
            size: (160, 90),
            flipped: false,
            transform: Transform::Normal,
            group: "Steam-42".into(),
        };
        for pixel in frame.bytes.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[40, 110, 200, 255]);
        }
        let mut manual = Encoder::new(&root, "Steam-42".into(), false).unwrap();
        for _ in 0..45 {
            manual.write(&frame).unwrap();
        }
        let path = manual.finish().unwrap().unwrap();
        probe(&path);
        assert!(path.with_extension("jpg").is_file());
        let mut replay = Encoder::new(&root, "Steam-42".into(), true).unwrap();
        assert!(replay.save_recent().is_err());
        for _ in 0..200 {
            replay.write(&frame).unwrap();
        }
        let end = Instant::now() + Duration::from_secs(5);
        while replay.segments().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let clip = replay.save_recent().unwrap();
        probe(&clip);
        replay.finish().unwrap();
        assert!(!replay.dir.exists());
        let mut fallback = Encoder::new(&root, "Steam-42".into(), true).unwrap();
        fallback.x264 = false;
        for _ in 0..140 {
            fallback.write(&frame).unwrap();
        }
        let end = Instant::now() + Duration::from_secs(5);
        while fallback.segments().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let clip = fallback.save_recent().unwrap();
        probe(&clip);
        fallback.finish().unwrap();
        let library = crate::capture::media_library(&root);
        assert_eq!(library.len(), 3);
        assert!(library.iter().all(|item| item.group == "Steam-42"));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn replay_pruning_preserves_active_segment_and_bounds_disk_use() {
        let root = std::env::temp_dir().join(format!("ps5-wc-replay-limit-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let mut replay = Encoder::new(&root, "Desktop".into(), true).unwrap();
        let mut index = String::new();
        for number in 0..21 {
            let name = format!("part-{number:08}.mkv");
            fs::File::create(replay.dir.join(&name))
                .unwrap()
                .set_len(8 * 1024 * 1024)
                .unwrap();
            if number < 20 {
                index.push_str(&format!("{name},0,2\n"));
            }
        }
        fs::write(replay.dir.join("segments.csv"), index).unwrap();
        replay.prune();
        let complete = replay.segments();
        assert!(complete.len() <= 15);
        assert!(
            complete
                .iter()
                .map(|path| path.metadata().unwrap().len())
                .sum::<u64>()
                <= REPLAY_BYTES
        );
        assert!(replay.dir.join("part-00000020.mkv").exists());
        drop(replay);
        fs::remove_dir_all(root).unwrap();
    }

    fn probe(path: &Path) {
        let output = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,width,height",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| line == "h264,1280,720" || line == "mpeg4,1280,720"),
            "{:?}",
            output
        );
    }
}
