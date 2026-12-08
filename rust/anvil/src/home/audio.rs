use std::{
    collections::HashMap,
    ffi::{c_char, c_void, CStr, CString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{self, NonNull},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Cue {
    Home,
    Peripherals,
    Move,
    Select,
    Cancel,
    Control,
    OptionsOpen,
    OptionsClose,
    Dialog,
    Typing,
}

impl Cue {
    const ALL: [Self; 10] = [
        Self::Home,
        Self::Peripherals,
        Self::Move,
        Self::Select,
        Self::Cancel,
        Self::Control,
        Self::OptionsOpen,
        Self::OptionsClose,
        Self::Dialog,
        Self::Typing,
    ];

    fn asset(self) -> (&'static str, f32) {
        match self {
            Self::Home => ("PS5_Home.mp3", 4.0),
            Self::Peripherals => ("PS5_Peripherals.mp3", 2.1),
            Self::Move => ("PS5_Change.mp3", 4.0),
            Self::Select => ("PS5_Select.mp3", 2.1),
            Self::Cancel => ("Cancel.mp3", 2.1),
            Self::Control => ("PS5_Control_Center.mp3", 2.1),
            Self::OptionsOpen => ("Open Option Menu.mp3", 2.1),
            Self::OptionsClose => ("Close Option Menu.mp3", 2.1),
            Self::Dialog => ("Open Dialog.mp3", 2.1),
            Self::Typing => ("Text Input.mp3", 2.1),
        }
    }
}

#[derive(Debug)]
pub(super) struct Audio {
    sender: Sender<Message>,
    ready: Arc<AtomicBool>,
}

enum Message {
    Cue(Cue, Instant),
    Music(bool),
}

impl Audio {
    pub(super) fn start(root: &Path) -> Self {
        let (send, receive) = mpsc::channel();
        let sfx = root.join("assets/sfx");
        let ready = Arc::new(AtomicBool::new(false));
        let worker_ready = ready.clone();
        thread::spawn(move || run(sfx, receive, worker_ready));
        Self { sender: send, ready }
    }

    pub(super) fn cue(&self, cue: Cue) {
        let _ = self.sender.send(Message::Cue(cue, Instant::now()));
    }

    pub(super) fn music(&self, enabled: bool) {
        let _ = self.sender.send(Message::Music(enabled));
    }

    pub(super) fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
}

#[repr(C)]
#[derive(Default)]
struct SfInfo {
    frames: i64,
    sample_rate: i32,
    channels: i32,
    format: i32,
    sections: i32,
    seekable: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioSpec {
    format: u32,
    channels: i32,
    frequency: i32,
}

const AUDIO: u32 = 0x10;
const FULL_VOLUME_GAIN: f32 = 0.90;
const DEFAULT_PLAYBACK: u32 = u32::MAX;
const FLOAT: u32 = if cfg!(target_endian = "little") {
    0x8120
} else {
    0x9120
};

#[link(name = "sndfile")]
extern "C" {
    fn sf_open(path: *const c_char, mode: i32, info: *mut SfInfo) -> *mut c_void;
    fn sf_close(file: *mut c_void) -> i32;
    fn sf_readf_float(file: *mut c_void, buffer: *mut f32, frames: i64) -> i64;
    fn sf_seek(file: *mut c_void, frames: i64, whence: i32) -> i64;
}

#[link(name = "SDL3")]
extern "C" {
    fn SDL_InitSubSystem(flags: u32) -> bool;
    fn SDL_QuitSubSystem(flags: u32);
    fn SDL_GetError() -> *const c_char;
    fn SDL_OpenAudioDevice(device: u32, spec: *const AudioSpec) -> u32;
    fn SDL_CloseAudioDevice(device: u32);
    fn SDL_CreateAudioStream(src: *const AudioSpec, dst: *const AudioSpec) -> *mut c_void;
    fn SDL_DestroyAudioStream(stream: *mut c_void);
    fn SDL_SetAudioStreamGain(stream: *mut c_void, gain: f32) -> bool;
    fn SDL_BindAudioStream(device: u32, stream: *mut c_void) -> bool;
    fn SDL_UnbindAudioStream(stream: *mut c_void);
    fn SDL_PutAudioStreamData(stream: *mut c_void, data: *const c_void, bytes: i32) -> bool;
    fn SDL_GetAudioStreamQueued(stream: *mut c_void) -> i32;
    fn SDL_ClearAudioStream(stream: *mut c_void) -> bool;
    fn SDL_FlushAudioStream(stream: *mut c_void) -> bool;
}

struct Track {
    file: NonNull<c_void>,
    info: SfInfo,
}

impl Track {
    fn open(path: &Path) -> Option<Self> {
        let path_arg = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut info = SfInfo::default();
        let file = NonNull::new(unsafe { sf_open(path_arg.as_ptr(), 0x10, &mut info) });
        if file.is_none() {
            tracing::warn!(?path, "Could not decode Console DE audio");
        }
        Some(Self { file: file?, info })
    }

    fn spec(&self) -> AudioSpec {
        AudioSpec {
            format: FLOAT,
            channels: self.info.channels,
            frequency: self.info.sample_rate,
        }
    }

    fn read(&mut self, samples: &mut [f32]) -> usize {
        let channels = self.info.channels as usize;
        let frames = (samples.len() / channels) as i64;
        unsafe { sf_readf_float(self.file.as_ptr(), samples.as_mut_ptr(), frames).max(0) as usize * channels }
    }

    fn rewind(&mut self) -> bool {
        (unsafe { sf_seek(self.file.as_ptr(), 0, 0) }) == 0
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        unsafe { sf_close(self.file.as_ptr()) };
    }
}

struct Device(u32);

impl Device {
    fn open() -> Option<Self> {
        unsafe {
            if SDL_InitSubSystem(AUDIO) {
                let id = SDL_OpenAudioDevice(DEFAULT_PLAYBACK, ptr::null());
                if id != 0 {
                    return Some(Self(id));
                }
                SDL_QuitSubSystem(AUDIO);
            }
            tracing::debug!(error = %CStr::from_ptr(SDL_GetError()).to_string_lossy(), "Console DE audio device unavailable");
        }
        None
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            SDL_CloseAudioDevice(self.0);
            SDL_QuitSubSystem(AUDIO);
        }
    }
}

struct Stream(NonNull<c_void>);

impl Stream {
    fn new(spec: &AudioSpec, gain: f32) -> Option<Self> {
        let stream = NonNull::new(unsafe { SDL_CreateAudioStream(spec, ptr::null()) })?;
        unsafe { SDL_SetAudioStreamGain(stream.as_ptr(), gain * FULL_VOLUME_GAIN) };
        Some(Self(stream))
    }

    fn bind(&self, device: &Device) -> bool {
        unsafe { SDL_BindAudioStream(device.0, self.0.as_ptr()) }
    }

    fn append(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        unsafe {
            SDL_PutAudioStreamData(
                self.0.as_ptr(),
                samples.as_ptr().cast(),
                std::mem::size_of_val(samples) as i32,
            )
        };
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { SDL_DestroyAudioStream(self.0.as_ptr()) };
    }
}

struct Effect {
    spec: AudioSpec,
    data: Vec<f32>,
    gain: f32,
}

impl Effect {
    fn bind(&self, device: &Device) -> Option<Stream> {
        Stream::new(&self.spec, self.gain).filter(|stream| stream.bind(device))
    }
}

fn run(root: PathBuf, receiver: mpsc::Receiver<Message>, ready: Arc<AtomicBool>) {
    let mut theme = Track::open(&root.join("PS5_Home_Menu.mp3"));
    let effects: HashMap<_, _> = Cue::ALL
        .into_iter()
        .filter_map(|cue| {
            let (name, gain) = cue.asset();
            let mut track = Track::open(&root.join(name))?;
            let mut data = vec![0.0; (track.info.frames * i64::from(track.info.channels)) as usize];
            let got = track.read(&mut data);
            data.truncate(got);
            if cue == Cue::Move {
                let channels = track.info.channels as usize;
                let rate = track.info.sample_rate as usize;
                // Keep the audible part of the tick and let the tapered tail
                // finish before another tick, even during held navigation.
                data.truncate(rate * 140 / 1000 * channels);
                let frame_count = data.len() / channels;
                let attack = (rate * 2 / 1000).max(1);
                let release = (rate * 12 / 1000).max(1);
                for (index, frame) in data.chunks_exact_mut(channels).enumerate() {
                    let fade_in = index as f32 / attack as f32;
                    let fade_out = (frame_count - 1 - index) as f32 / release as f32;
                    let gain = fade_in.min(fade_out).min(1.0);
                    frame.iter_mut().for_each(|sample| *sample *= gain);
                }
            }
            Some((
                cue,
                Effect {
                    spec: track.spec(),
                    data,
                    gain,
                },
            ))
        })
        .collect();

    // Streams drop before the device. Decode/prebuffer on this worker, away from the renderer.
    let mut device = None;
    let mut music = None;
    let mut streams = HashMap::<Cue, Stream>::new();
    let mut playing = false;
    let mut requested = false;
    let mut pending = Vec::new();
    // Music has its own stream, so a longer decode buffer absorbs scheduling
    // delays without delaying navigation effects or pausing music on launch.
    let chunk = theme.as_ref().map_or(0, |track| {
        (track.info.sample_rate as usize / 8).max(1) * track.info.channels as usize
    });
    let mut samples = vec![0.0; chunk];
    let mut next_device_attempt = Instant::now();
    let mut attempts = 0;
    loop {
        let timeout = if device.is_none() {
            Some(next_device_attempt.saturating_duration_since(Instant::now()))
        } else if requested && music.is_some() {
            Some(Duration::from_millis(60))
        } else {
            None
        };
        let message = match timeout {
            Some(timeout) => match receiver.recv_timeout(timeout) {
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => {
                let Ok(message) = receiver.recv() else { break };
                Some(message)
            }
        };
        match message {
            Some(Message::Music(enabled)) => requested = enabled,
            Some(Message::Cue(cue, requested_at)) => pending.push((cue, requested_at)),
            None => (),
        }
        if device.is_none() && Instant::now() >= next_device_attempt {
            device = Device::open();
            attempts += 1;
            next_device_attempt = Instant::now() + Duration::from_millis(if attempts < 4 { 100 } else { 750 });
            if let Some(device) = &device {
                music = theme.as_ref().and_then(|track| Stream::new(&track.spec(), 0.25));
                for cue in [Cue::Home, Cue::Peripherals] {
                    if let Some(stream) = effects.get(&cue).and_then(|effect| effect.bind(device)) {
                        streams.insert(cue, stream);
                    }
                }
                ready.store(true, Ordering::Release);
                tracing::debug!("Console DE audio mixer ready");
            }
        }
        let Some(device) = &device else {
            // Keep only the latest cue while the login audio service starts.
            if pending.len() > 1 {
                pending.drain(..pending.len() - 1);
            }
            continue;
        };
        for (cue, requested_at) in pending.drain(..) {
            if matches!(cue, Cue::Home | Cue::Peripherals)
                && requested_at.elapsed() > Duration::from_millis(250)
            {
                continue;
            }
            let Some(effect) = effects.get(&cue) else {
                continue;
            };
            if let std::collections::hash_map::Entry::Vacant(entry) = streams.entry(cue) {
                if let Some(stream) = effect.bind(device) {
                    entry.insert(stream);
                }
            }
            if let Some(stream) = streams.get(&cue) {
                if cue == Cue::Move {
                    if unsafe { SDL_GetAudioStreamQueued(stream.0.as_ptr()) } > 0 {
                        continue;
                    }
                } else {
                    unsafe { SDL_ClearAudioStream(stream.0.as_ptr()) };
                }
                stream.append(&effect.data);
                unsafe { SDL_FlushAudioStream(stream.0.as_ptr()) };
                tracing::debug!(?cue, "Queued Console DE sound");
            }
        }
        if let (Some(music), Some(track)) = (&music, &mut theme) {
            if requested != playing {
                if requested {
                    playing = music.bind(device);
                } else {
                    unsafe { SDL_UnbindAudioStream(music.0.as_ptr()) };
                    playing = false;
                }
            }
            if playing
                && unsafe { SDL_GetAudioStreamQueued(music.0.as_ptr()) } < std::mem::size_of_val(samples.as_slice()) as i32
            {
                let mut read = track.read(&mut samples);
                if read == 0 && track.rewind() {
                    read = track.read(&mut samples);
                }
                music.append(&samples[..read]);
            }
        }
    }
}
