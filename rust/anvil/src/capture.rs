//! On-demand framebuffer capture. Encoding and file I/O stay off the render loop.
use std::{
    fs::{self, OpenOptions},
    io::{self, BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::mpsc::{self, SyncSender},
    thread,
    time::Instant,
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            gles::GlesRenderbuffer, Blit, ErasedContextId, ExportMem, Offscreen, TextureFilter,
            TextureMapping,
        },
    },
    output::Output,
    reexports::calloop::channel::{channel, Event},
    utils::{Buffer, Rectangle, Size, Transform},
};

use crate::{state::Backend, AnvilState};

#[derive(Default, Debug)]
pub(crate) struct Capture {
    pub(super) pending: Option<String>,
    writer: Option<SyncSender<Frame>>,
    updates: Option<smithay::reexports::calloop::channel::Sender<ScreenshotUpdate>>,
    pub(crate) recording: crate::recording::Recording,
    recorded_output: Option<Output>,
}

/// Kept with the output that owns the bound target, including on multi-GPU systems.
#[derive(Debug, Default)]
pub(crate) struct CaptureBuffer(Option<(ErasedContextId, GlesRenderbuffer)>);

impl CaptureBuffer {
    pub(crate) fn get<R: Offscreen<GlesRenderbuffer>>(
        &mut self,
        renderer: &mut R,
        size: Size<i32, Buffer>,
    ) -> Result<&mut GlesRenderbuffer, String>
    where
        R::TextureId: 'static,
    {
        let context = renderer.context_id().erased();
        if self
            .0
            .as_ref()
            .is_none_or(|(owner, buffer)| owner != &context || buffer.size() != size)
        {
            let buffer = renderer
                .create_buffer(Fourcc::Abgr8888, size)
                .map_err(|error| error.to_string())?;
            self.0 = Some((context, buffer));
        }
        Ok(&mut self.0.as_mut().unwrap().1)
    }

    pub(crate) fn clear(&mut self) {
        self.0 = None;
    }
}

#[derive(Clone, Copy)]
pub(super) enum CaptureSource {
    Scanout(Transform),
    Window,
}

impl CaptureSource {
    fn video_size(self, size: Size<i32, Buffer>) -> Size<i32, Buffer> {
        use crate::recording::{VIDEO_HEIGHT, VIDEO_WIDTH};
        let transform = match self {
            Self::Scanout(transform) => transform,
            Self::Window => Transform::Normal,
        };
        let bounds = transform.transform_size(Size::<i32, Buffer>::from((VIDEO_WIDTH, VIDEO_HEIGHT)));
        let factor = (f64::from(bounds.w) / f64::from(size.w))
            .min(f64::from(bounds.h) / f64::from(size.h))
            .min(1.0);
        let even = |pixels| ((f64::from(pixels) * factor).round() as i32 / 2 * 2).max(2);
        (even(size.w), even(size.h)).into()
    }

    fn orientation(self, mapping_flipped: bool) -> (Transform, bool) {
        // Smithay draws row zero at the start of a scanout buffer. Winit
        // mirrors its EGL surface for presentation, reversing the row order.
        // A GPU downsample preserves that order for either source.
        match self {
            Self::Scanout(transform) => (transform, !mapping_flipped),
            Self::Window => (Transform::Normal, mapping_flipped),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Frame {
    pub(crate) bytes: Vec<u8>,
    pub(crate) size: (u32, u32),
    pub(crate) flipped: bool,
    pub(crate) transform: Transform,
    pub(crate) group: String,
}

#[derive(Debug)]
enum ScreenshotUpdate {
    Previous(PathBuf),
    Saved(Result<PathBuf, String>),
}

pub(super) fn install<B: Backend + 'static>(state: &mut AnvilState<B>) {
    let (updates, receive) = channel();
    if state
        .handle
        .insert_source(receive, |event, _, state| {
            match event {
                Event::Msg(ScreenshotUpdate::Previous(path)) => state.home.restore_screenshot(path),
                Event::Msg(ScreenshotUpdate::Saved(result)) => state.home.capture_complete(result),
                Event::Closed => (),
            }
        })
        .is_err()
    {
        return;
    }
    let root = state.home.root.join("state/screenshots");
    let media_root = state.home.root.clone();
    let (media_send, media_receive) = channel();
    let _ = state.handle.insert_source(media_receive, |event, _, state| {
        if let Event::Msg(media) = event {
            state.home.update_media(media);
        }
    });
    let (send, frames) = mpsc::sync_channel(1);
    state.capture.writer = Some(send);
    state.capture.updates = Some(updates.clone());
    thread::spawn(move || {
        let _ = media_send.send(media_library(&media_root));
        if let Some(path) = latest_shot(&root) {
            let _ = updates.send(ScreenshotUpdate::Previous(path));
        }
        for frame in frames {
            let result = encode(&root, frame).map_err(|error| error.to_string());
            if updates.send(ScreenshotUpdate::Saved(result)).is_err() {
                break;
            }
            let _ = media_send.send(media_library(&media_root));
        }
    });
}

impl Capture {
    pub(super) fn needed(&mut self, output: &Output, changed: bool, at: Instant) -> bool {
        if self.recording.active() {
            let switched = self.recorded_output.as_ref() != Some(output);
            if switched {
                self.recorded_output = Some(output.clone());
            }
            self.recording.observe_damage(changed || switched);
        }
        self.pending.is_some() || self.recording.due(at)
    }

    pub(super) fn queue(&mut self, group: String) {
        if self.writer.is_some() {
            self.pending = Some(group);
        }
    }

    fn screenshot_error(&self, error: String) {
        if let Some(updates) = &self.updates {
            let _ = updates.send(ScreenshotUpdate::Saved(Err(error)));
        }
    }

    pub(super) fn read_failed(&mut self, error: String) {
        if self.pending.take().is_some() {
            self.screenshot_error(error.clone());
        }
        if self.recording.active() {
            self.recording.cancel(error);
        }
    }

    pub(super) fn read<R: ExportMem + Offscreen<GlesRenderbuffer> + Blit>(
        &mut self,
        renderer: &mut R,
        framebuffer: &R::Framebuffer<'_>,
        size: Size<i32, Buffer>,
        source: CaptureSource,
        presentation: Instant,
        downsample: &mut CaptureBuffer,
    ) -> Result<(), String>
    where
        R::TextureId: 'static,
    {
        let recording = self.recording.due(presentation);
        let screenshot = self.pending.take();
        if !recording && screenshot.is_none() {
            return Ok(());
        }
        if let (Some(group), Some(writer)) = (screenshot, &self.writer) {
            let result = read_frame(renderer, framebuffer, size, source, group, Vec::new()).and_then(|frame| {
                writer.try_send(frame).map_err(|error| match error {
                    mpsc::TrySendError::Full(_) => "A screenshot is already being saved.".to_owned(),
                    mpsc::TrySendError::Disconnected(_) => "The screenshot writer has stopped.".to_owned(),
                })
            });
            if let Err(error) = result {
                self.screenshot_error(error);
            }
        }
        if recording {
            // Downsample on the GPU before transferring pixels to the CPU.
            // Screenshot requests retain their full output resolution.
            let target = source.video_size(size);
            let pixels = self.recording.take_pixels();
            let frame = if target == size {
                read_frame(renderer, framebuffer, size, source, String::new(), pixels)?
            } else {
                let buffer = downsample.get(renderer, target)?;
                let mut target_frame = renderer.bind(buffer).map_err(|error| error.to_string())?;
                renderer
                    .blit(
                        framebuffer,
                        &mut target_frame,
                        Rectangle::from_size((size.w, size.h).into()),
                        Rectangle::from_size((target.w, target.h).into()),
                        TextureFilter::Linear,
                    )
                    .map_err(|error| error.to_string())?;
                read_frame(renderer, &target_frame, target, source, String::new(), pixels)?
            };
            self.recording.frame(frame, presentation);
        }
        Ok(())
    }
}

fn read_frame<R: ExportMem>(
    renderer: &mut R,
    framebuffer: &R::Framebuffer<'_>,
    size: Size<i32, Buffer>,
    source: CaptureSource,
    group: String,
    mut bytes: Vec<u8>,
) -> Result<Frame, String> {
    let mapping = renderer
        .copy_framebuffer(framebuffer, Rectangle::from_size(size), Fourcc::Abgr8888)
        .map_err(|error| error.to_string())?;
    let (transform, flipped) = source.orientation(mapping.flipped());
    let mapped = renderer.map_texture(&mapping).map_err(|error| error.to_string())?;
    bytes.clear();
    bytes.extend_from_slice(mapped);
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
        Transform::_270 | Transform::Flipped90 => image.rotate270(),
        Transform::_180 | Transform::Flipped180 => image.rotate180(),
        Transform::_90 | Transform::Flipped270 => image.rotate90(),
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
            Transform::Flipped | Transform::Flipped90 | Transform::Flipped180 | Transform::Flipped270
        ) {
            filters.push("hflip");
        }
        match self.transform {
            Transform::_270 | Transform::Flipped90 => filters.push("transpose=2"),
            Transform::_180 | Transform::Flipped180 => {
                filters.push("hflip");
                filters.push("vflip");
            }
            Transform::_90 | Transform::Flipped270 => filters.push("transpose=1"),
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
        for group in fs::read_dir(root.join(directory)).into_iter().flatten().flatten() {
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

#[cfg(test)]
mod orientation_tests {
    use super::*;
    use smithay::backend::{
        egl::{native::EGLSurfacelessDisplay, EGLContext, EGLDisplay},
        renderer::{gles::GlesRenderer, Bind, Frame as _, Renderer},
    };

    #[test]
    #[ignore = "requires a surfaceless EGL implementation"]
    fn scanout_and_window_captures_keep_displayed_corners() {
        let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.unwrap();
        let context = EGLContext::new(&display).unwrap();
        let mut renderer = unsafe { GlesRenderer::new(context) }.unwrap();
        let mut buffer = CaptureBuffer::default();
        let dir = std::env::temp_dir().join(format!("ps5-wc-orientation-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("frame.rgba");
        let size = Size::from((80, 48));
        for transform in [
            Transform::Normal, Transform::_90, Transform::_180, Transform::_270,
            Transform::Flipped, Transform::Flipped90, Transform::Flipped180, Transform::Flipped270,
        ] {
            let buffer = buffer.get(&mut renderer, size).unwrap();
            let mut target = renderer.bind(buffer).unwrap();
            let (w, h) = transform.transform_size(size).into();
            let mut render = renderer.render(&mut target, (size.w, size.h).into(), transform.invert()).unwrap();
            let colors = [[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0], [1.0; 4]];
            for (index, color) in colors.iter().enumerate() {
                let origin = (index as i32 % 2 * w / 2, index as i32 / 2 * h / 2);
                render.clear((*color).into(), &[Rectangle::new(origin.into(), (w / 2, h / 2).into())]).unwrap();
            }
            render.finish().unwrap().wait().unwrap();
            let mut sources = vec![CaptureSource::Scanout(transform)];
            if transform == Transform::Flipped180 {
                sources.push(CaptureSource::Window);
            }
            for source in sources {
                let frame = read_frame(&mut renderer, &target, size, source, "fixture".into(), Vec::new()).unwrap();
                fs::write(&raw, &frame.bytes).unwrap();
                let movie = std::process::Command::new("ffmpeg")
                    .args(["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-video_size", "80x48", "-i"])
                    .arg(&raw)
                    .args(["-vf", &format!("{}format=rgb24", frame.filters()),
                           "-frames:v", "1", "-threads", "1", "-f", "rawvideo", "-"])
                    .output().unwrap();
                assert!(movie.status.success(), "{}", String::from_utf8_lossy(&movie.stderr));
                let path = encode(&dir, frame).unwrap();
                let image = image::open(path).unwrap().into_rgb8();
                assert_eq!(movie.stdout.as_slice(), image.as_raw().as_slice(), "{transform:?} video");
                assert_eq!(image.dimensions(), (w as u32, h as u32));
                for (index, color) in colors.iter().enumerate() {
                    let x = (index as u32 % 2 * 2 + 1) * image.width() / 4;
                    let y = (index as u32 / 2 * 2 + 1) * image.height() / 4;
                    let expected = color.map(|channel| (channel * 255.0) as u8);
                    assert_eq!(&image.get_pixel(x, y).0, &expected[..3], "{transform:?} corner {index}");
                }
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
