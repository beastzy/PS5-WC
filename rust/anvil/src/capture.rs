//! On-demand framebuffer capture. Encoding and file I/O stay off the render loop.
use std::{
    fs::{self, OpenOptions},
    io::{self, BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::mpsc::{self, SyncSender},
    thread,
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            gles::GlesRenderbuffer, Blit, ExportMem, Offscreen, TextureFilter, TextureMapping,
        },
    },
    reexports::calloop::channel::{channel, Event},
    utils::{Buffer, Rectangle, Size, Transform},
};

use crate::{state::Backend, AnvilState};

#[derive(Default, Debug)]
pub(crate) struct Capture {
    pub(super) pending: Option<String>,
    writer: Option<SyncSender<Frame>>,
    pub(crate) recording: crate::recording::Recording,
}

#[derive(Clone)]
pub(crate) struct Frame {
    pub(crate) bytes: Vec<u8>,
    pub(crate) size: (u32, u32),
    pub(crate) flipped: bool,
    pub(crate) transform: Transform,
    pub(crate) group: String,
}

pub(super) fn install<B: Backend + 'static>(state: &mut AnvilState<B>) {
    let (updates, receive) = channel();
    if state
        .handle
        .insert_source(receive, |event, _, state| {
            if let Event::Msg(result) = event {
                state.home.capture_complete(result);
            }
        })
        .is_err()
    {
        return;
    }
    let root = state.home.root.join("state/screenshots");
    let media_root = state.home.root.clone();
    let (media_send, media_receive) = channel();
    let _ = state
        .handle
        .insert_source(media_receive, |event, _, state| {
            if let Event::Msg(media) = event {
                state.home.update_media(media);
            }
        });
    let (send, frames) = mpsc::sync_channel(1);
    state.capture.writer = Some(send);
    thread::spawn(move || {
        let _ = media_send.send(media_library(&media_root));
        if let Some(path) = latest_shot(&root) {
            let _ = updates.send(Ok(Some(path)));
        }
        for frame in frames {
            let result = encode(&root, frame)
                .map(Some)
                .map_err(|error| error.to_string());
            let _ = media_send.send(media_library(&media_root));
            if updates.send(result).is_err() {
                break;
            }
        }
    });
}

impl Capture {
    pub(crate) fn needed(&self) -> bool {
        self.pending.is_some() || self.recording.due()
    }

    pub(super) fn queue(&mut self, group: String) {
        if self.writer.is_some() {
            self.pending = Some(group);
        }
    }

    pub(super) fn read<R: ExportMem + Offscreen<GlesRenderbuffer> + Blit>(
        &mut self,
        renderer: &mut R,
        framebuffer: &R::Framebuffer<'_>,
        size: Size<i32, Buffer>,
        transform: Transform,
    ) -> Result<(), String> {
        let recording = self.recording.due();
        let screenshot = self.pending.take();
        if !recording && screenshot.is_none() {
            return Ok(());
        }
        let started = std::time::Instant::now();
        if let (Some(group), Some(writer)) = (screenshot, &self.writer) {
            let frame = read_frame(renderer, framebuffer, size, transform, group)?;
            writer
                .try_send(frame)
                .map_err(|_| "A screenshot is already being saved.".to_owned())?;
        }
        if recording {
            // Downsample on the GPU before transferring pixels to the CPU.
            // Screenshot requests retain their full output resolution.
            let factor = (1280.0 / f64::from(size.w))
                .min(720.0 / f64::from(size.h))
                .min(1.0);
            let target = Size::from((
                ((f64::from(size.w) * factor) as i32 / 2 * 2).max(2),
                ((f64::from(size.h) * factor) as i32 / 2 * 2).max(2),
            ));
            let mut buffer: GlesRenderbuffer = renderer
                .create_buffer(Fourcc::Abgr8888, target)
                .map_err(|error| error.to_string())?;
            let mut target_frame = renderer
                .bind(&mut buffer)
                .map_err(|error| error.to_string())?;
            renderer
                .blit(
                    framebuffer,
                    &mut target_frame,
                    Rectangle::from_size((size.w, size.h).into()),
                    Rectangle::from_size((target.w, target.h).into()),
                    TextureFilter::Linear,
                )
                .map_err(|error| error.to_string())?;
            let frame = read_frame(renderer, &target_frame, target, transform, String::new())?;
            self.recording.frame(frame);
            if started.elapsed() > std::time::Duration::from_millis(4) {
                self.recording.backoff();
            }
        }
        Ok(())
    }
}

fn read_frame<R: ExportMem>(
    renderer: &mut R,
    framebuffer: &R::Framebuffer<'_>,
    size: Size<i32, Buffer>,
    transform: Transform,
    group: String,
) -> Result<Frame, String> {
    let mapping = renderer
        .copy_framebuffer(framebuffer, Rectangle::from_size(size), Fourcc::Abgr8888)
        .map_err(|error| error.to_string())?;
    let flipped = mapping.flipped();
    let bytes = renderer
        .map_texture(&mapping)
        .map_err(|error| error.to_string())?
        .to_vec();
    Ok(Frame {
        bytes,
        size: (size.w as u32, size.h as u32),
        flipped,
        transform,
        group,
    })
}

fn encode(root: &Path, frame: Frame) -> io::Result<PathBuf> {
    let dir = root.join(frame.group);
    fs::create_dir_all(&dir)?;
    let name = format!("{}.png", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S-%f"));
    let path = dir.join(name);
    let scratch = path.with_extension("part");
    let (width, height) = frame.size;
    let Some(mut image) = image::RgbaImage::from_vec(width, height, frame.bytes) else {
        return Err(io::Error::other("Invalid framebuffer length"));
    };
    if frame.flipped {
        image::imageops::flip_vertical_in_place(&mut image);
    }
    for pixel in image.pixels_mut() {
        pixel.0[3] = 255;
    }
    let mut image = image::DynamicImage::ImageRgba8(image);
    if matches!(
        frame.transform,
        Transform::Flipped | Transform::Flipped90 | Transform::Flipped180 | Transform::Flipped270
    ) {
        image = image.fliph();
    }
    image = match frame.transform {
        Transform::_90 | Transform::Flipped90 => image.rotate270(),
        Transform::_180 | Transform::Flipped180 => image.rotate180(),
        Transform::_270 | Transform::Flipped270 => image.rotate90(),
        _ => image,
    };
    let result = (|| {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&scratch)?;
        let mut writer = BufWriter::new(file);
        image
            .write_to(&mut writer, image::ImageFormat::Png)
            .map_err(io::Error::other)?;
        writer.flush()?;
        fs::rename(&scratch, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&scratch);
    }
    result.map(|()| path)
}

fn latest_shot(root: &Path) -> Option<PathBuf> {
    let mut latest = None;
    let mut modified = None;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        let paths = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            fs::read_dir(path)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|child| child.path())
                .collect()
        } else {
            vec![path]
        };
        for path in paths {
            if path.extension().and_then(|ext| ext.to_str()) != Some("png") {
                continue;
            }
            let Some(time) = path.metadata().and_then(|meta| meta.modified()).ok() else {
                continue;
            };
            if modified.is_none_or(|last| time > last) {
                latest = Some(path);
                modified = Some(time);
            }
        }
    }
    latest
}

impl Frame {
    pub(crate) fn filters(&self) -> String {
        let mut filters = Vec::new();
        if self.flipped {
            filters.push("vflip");
        }
        if matches!(
            self.transform,
            Transform::Flipped
                | Transform::Flipped90
                | Transform::Flipped180
                | Transform::Flipped270
        ) {
            filters.push("hflip");
        }
        match self.transform {
            Transform::_90 | Transform::Flipped90 => filters.push("transpose=2"),
            Transform::_180 | Transform::Flipped180 => {
                filters.push("hflip");
                filters.push("vflip");
            }
            Transform::_270 | Transform::Flipped270 => filters.push("transpose=1"),
            _ => (),
        }
        if filters.is_empty() {
            String::new()
        } else {
            format!("{},", filters.join(","))
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Media {
    pub(crate) path: PathBuf,
    pub(crate) group: String,
    pub(crate) video: bool,
    modified: std::time::SystemTime,
}
impl Media {
    pub(crate) fn label(&self) -> String {
        format!(
            "{} · {}",
            self.group,
            self.path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .chars()
                .take(19)
                .collect::<String>()
        )
    }
    pub(crate) fn preview(&self) -> Option<PathBuf> {
        let path = if self.video {
            self.path.with_extension("jpg")
        } else {
            self.path.clone()
        };
        path.is_file().then_some(path)
    }
}
pub(crate) fn media_library(root: &Path) -> Vec<Media> {
    let mut media = Vec::new();
    for directory in ["state/screenshots", "state/recordings"] {
        for group in fs::read_dir(root.join(directory))
            .into_iter()
            .flatten()
            .flatten()
        {
            if !group.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            for entry in fs::read_dir(group.path()).into_iter().flatten().flatten() {
                if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                    continue;
                }
                let path = entry.path();
                if path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().contains(".part."))
                {
                    continue;
                }
                let video = match path.extension().and_then(|ext| ext.to_str()) {
                    Some("mp4") => true,
                    Some("png") => false,
                    _ => continue,
                };
                let modified = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                media.push(Media {
                    path,
                    group: group.file_name().to_string_lossy().into_owned(),
                    video,
                    modified,
                });
            }
        }
    }
    media.sort_by_key(|item| std::cmp::Reverse(item.modified));
    media
}
