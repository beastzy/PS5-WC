//! Read physical gamepads on the active Linux seat. Grab while the menu or
//! Red's keyboard bridge owns input, and observe Guide during gameplay.
mod cyclone;

use std::{
    collections::HashMap,
    ffi::{c_int, c_long, c_uint, c_void},
    fs::{File, OpenOptions},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use smithay::{
    input::keyboard::Keysym,
    reexports::{
        calloop::channel::{channel, Event},
        rustix::{
            event::{eventfd, poll, EventfdFlags, PollFd, PollFlags, Timespec},
            io::{read, retry_on_intr, write},
        },
        udev,
    },
};

use super::{dispatch, owns_gamepad, owns_red_gamepad, red_key, ButtonGesture, PadAction};
use crate::{state::Backend, AnvilState};

const INACTIVE: u8 = 0;
const GAME: u8 = 1;
const MENU: u8 = 2;
const RED: u8 = 3;
const EV_KEY: c_uint = 1;
const EV_ABS: c_uint = 3;
const ABS_HAT0X: c_uint = 0x10;
const ABS_HAT0Y: c_uint = 0x11;
const BTN_SOUTH: c_uint = 0x130;
const BTN_EAST: c_uint = 0x131;
const BTN_TL: c_uint = 0x136;
const BTN_TR: c_uint = 0x137;
const BTN_START: c_uint = 0x13b;
const BTN_MODE: c_uint = 0x13c;
const DPAD: std::ops::RangeInclusive<c_uint> = 0x220..=0x223;

#[repr(C)]
#[derive(Default)]
struct InputEvent {
    seconds: c_long,
    microseconds: c_long,
    kind: u16,
    code: u16,
    value: i32,
}

#[link(name = "evdev")]
extern "C" {
    fn libevdev_new_from_fd(fd: c_int, dev: *mut *mut c_void) -> c_int;
    fn libevdev_free(dev: *mut c_void);
    fn libevdev_get_id_vendor(dev: *const c_void) -> c_int;
    fn libevdev_get_id_product(dev: *const c_void) -> c_int;
    fn libevdev_has_event_code(dev: *const c_void, kind: c_uint, code: c_uint) -> c_int;
    fn libevdev_get_event_value(dev: *const c_void, kind: c_uint, code: c_uint) -> c_int;
    fn libevdev_grab(dev: *mut c_void, mode: c_int) -> c_int;
    fn libevdev_next_event(dev: *mut c_void, flags: c_uint, event: *mut InputEvent) -> c_int;
}

struct Pad {
    dev: NonNull<c_void>,
    file: File,
    more_events: bool,
    retry_grab: Option<Instant>,
    battery: Option<PathBuf>,
    guide: ButtonGesture,
    share: ButtonGesture,
    hardware: PathBuf,
    gamepad: bool,
    capture_keys: Vec<u32>,
    grabbed: bool,
}

impl Pad {
    fn open(path: &Path, hardware: PathBuf, battery: Option<PathBuf>, primary: bool, playstation: bool) -> Option<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(smithay::reexports::rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(path)
            .ok()?;
        let mut dev = std::ptr::null_mut();
        if unsafe { libevdev_new_from_fd(file.as_raw_fd(), &mut dev) } != 0 {
            return None;
        }
        let has = |code| unsafe { libevdev_has_event_code(dev, EV_KEY, code) != 0 };
        let gamepad = primary && has(BTN_SOUTH);
        let vendor = unsafe { libevdev_get_id_vendor(dev) };
        let product = unsafe { libevdev_get_id_product(dev) };
        let playstation = playstation || (vendor == 0x054c && matches!(product, 0x05c4 | 0x09cc | 0x0ba0 | 0x0ce6 | 0x0df2));
        let mut capture_keys: Vec<_> = [99, 167, 210, 212].into_iter().filter(|&k| has(k)).collect();
        if gamepad {
            // Select is Share/Create on PlayStation, and View/Minus on other layouts.
            if playstation && has(0x13a) { capture_keys.push(0x13a); }
            if vendor == 0x057e && has(0x135) { capture_keys.push(0x135); }
            if has(0x2c0) && !(0x2c1..=0x2c3).all(has) { capture_keys.push(0x2c0); }
        }
        if !gamepad && capture_keys.is_empty() {
            unsafe { libevdev_free(dev) };
            return None;
        }
        Some(Self {
            dev: NonNull::new(dev)?,
            hardware, gamepad, capture_keys,
            file,
            more_events: false,
            retry_grab: None,
            battery,
            guide: ButtonGesture::guide(),
            share: ButtonGesture::share(),
            grabbed: false,
        })
    }

    fn event_value(&self, kind: c_uint, code: c_uint) -> i32 {
        unsafe { libevdev_get_event_value(self.dev.as_ptr(), kind, code) }
    }

    fn handoff(&mut self, grab: bool) {
        if !self.gamepad || self.grabbed == grab {
            self.retry_grab = None;
            return;
        }
        // Let both sides see the release of buttons they owned. A hold can
        // show Home immediately, then transfer input when Guide is released.
        let held = (BTN_SOUTH..=0x13e)
            .chain(DPAD)
            .any(|code| self.event_value(EV_KEY, code) != 0);
        self.retry_grab = None;
        if held
            || [ABS_HAT0X, ABS_HAT0Y]
                .iter()
                .any(|&code| self.event_value(EV_ABS, code) != 0)
        {
            return;
        }
        // libevdev_grab_mode values LIBEVDEV_GRAB and LIBEVDEV_UNGRAB.
        if unsafe { libevdev_grab(self.dev.as_ptr(), if grab { 3 } else { 4 }) } == 0 {
            self.grabbed = grab;
        } else {
            // Another client may still hold an exclusive grab when Home opens.
            self.retry_grab = Some(Instant::now() + Duration::from_millis(16));
        }
    }

    fn poll(&mut self, mode: u8, raw_share: bool, mut send: impl FnMut(PadAction)) -> bool {
        if raw_share { self.share.cancel(); }
        let mut event = InputEvent::default();
        self.more_events = true;
        // Bound work when reconnecting or when an analog device produces a burst.
        for _ in 0..256 {
            let result = unsafe { libevdev_next_event(self.dev.as_ptr(), 2, &mut event) };
            if result < 0 {
                if result == -4 {
                    continue;
                }
                if result == -11 {
                    self.more_events = false;
                    break;
                }
                return false;
            }
            if result == 1 {
                // Recover the internal state after SYN_DROPPED. The missed
                // events aren't suitable for menu navigation or gestures.
                self.guide.cancel();
                self.share.cancel();
                while unsafe { libevdev_next_event(self.dev.as_ptr(), 1, &mut event) } == 1 {}
                continue;
            }
            match (
                c_uint::from(event.kind),
                c_uint::from(event.code),
                event.value,
            ) {
                (EV_KEY, BTN_MODE, 0 | 1) if self.gamepad => {
                    if let Some(action) = self.guide.button(event.value == 1, Instant::now()) {
                        send(action);
                    }
                }
                (EV_KEY, code, value) if self.capture_keys.contains(&code) => {
                    if !raw_share && matches!(value, 0 | 1) {
                        if let Some(action) = self.share.button(value == 1, Instant::now()) {
                            send(action);
                        }
                    }
                }
                (EV_KEY, code, value @ (1 | 2))
                    if self.grabbed && (mode == RED || (mode == MENU && value == 1)) =>
                {
                    if let Some(action) = navigation(mode, code) {
                        send(action);
                    }
                }
                (EV_ABS, ABS_HAT0X | ABS_HAT0Y, -1 | 1)
                    if self.grabbed && matches!(mode, MENU | RED) =>
                {
                    let button = match (c_uint::from(event.code), event.value) {
                        (ABS_HAT0X, -1) => 0x222,
                        (ABS_HAT0X, _) => 0x223,
                        (_, -1) => 0x220,
                        _ => 0x221,
                    };
                    if let Some(action) = navigation(mode, button) {
                        send(action);
                    }
                }
                _ => (),
            }
        }
        let now = Instant::now();
        for action in [self.guide.tick(now), self.share.tick(now)].into_iter().flatten() {
            send(action);
        }
        self.handoff(matches!(mode, MENU | RED));
        true
    }

    fn identity(&self) -> (u16, u16) {
        unsafe {
            (
                libevdev_get_id_vendor(self.dev.as_ptr()) as u16,
                libevdev_get_id_product(self.dev.as_ptr()) as u16,
            )
        }
    }

    fn battery(&self) -> Option<u8> {
        let path = self.battery.as_ref()?;
        std::fs::read_to_string(path)
            .ok()?
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|x| *x <= 100)
    }
}

impl Drop for Pad {
    fn drop(&mut self) {
        // Closing the file releases any grab even if the device went away.
        unsafe { libevdev_free(self.dev.as_ptr()) };
    }
}

fn navigation(mode: u8, button: c_uint) -> Option<PadAction> {
    if mode == RED {
        red_key(button).map(PadAction::RedKey)
    } else {
        key(button).map(PadAction::Key)
    }
}

fn key(code: c_uint) -> Option<Keysym> {
    Some(match code {
        BTN_SOUTH => Keysym::Return,
        BTN_EAST => Keysym::Escape,
        BTN_TL => Keysym::ISO_Left_Tab,
        BTN_TR => Keysym::Tab,
        BTN_START => Keysym::Menu,
        0x220 => Keysym::Up,
        0x221 => Keysym::Down,
        0x222 => Keysym::Left,
        0x223 => Keysym::Right,
        _ => return None,
    })
}

fn battery_path(device: &udev::Device) -> Option<PathBuf> {
    let parent = device.parent_with_subsystem("hid").ok()??;
    std::fs::read_dir("/sys/class/power_supply")
        .ok()?
        .flatten()
        .find_map(|entry| {
            let path = entry.path().canonicalize().ok()?;
            let capacity = path.join("capacity");
            (path.starts_with(parent.syspath()) && capacity.is_file()).then_some(capacity)
        })
}

fn hardware(device: &udev::Device) -> Option<udev::Device> {
    device.parent_with_subsystem_devtype("usb", "usb_device").ok().flatten()
        .or_else(|| device.parent_with_subsystem("hid").ok().flatten())
}

fn scan(pads: &mut HashMap<PathBuf, Pad>, seat: &str) {
    let Ok(mut devices) = udev::Enumerator::new() else { return };
    if devices.match_subsystem("input").is_err() { return }
    let Ok(devices) = devices.scan_devices() else { return };
    let candidates: Vec<_> = devices.filter(|device| {
        device.sysname().as_encoded_bytes().starts_with(b"event")
            && !device.syspath().starts_with("/sys/devices/virtual/input")
            && device.property_value("ID_SEAT").and_then(|s| s.to_str()).unwrap_or("seat0") == seat
    }).collect();
    let primary = |device: &udev::Device| device.property_value("ID_INPUT_JOYSTICK").is_some_and(|v| v == "1");
    let roots: Vec<_> = candidates.iter().filter(|d| primary(d))
        .filter_map(hardware).map(|d| d.syspath().to_owned()).collect();
    for device in candidates {
        let Some(path) = device.devnode() else { continue };
        if pads.contains_key(path) { continue }
        let is_pad = primary(&device);
        let parent = hardware(&device);
        let physical = parent.as_ref().map_or(device.syspath(), |d| d.syspath());
        // Companion keys must belong to this seat's physical controller.
        if !is_pad && !parent.as_ref().is_some_and(cyclone::receiver) && !roots.iter().any(|p| p == physical) {
            continue;
        }
        let playstation = device.parent_with_subsystem("hid").ok().flatten()
            .is_some_and(|hid| hid.driver().is_some_and(|v| v == "playstation"));
        if let Some(pad) = Pad::open(path, physical.to_owned(), battery_path(&device), is_pad, playstation) {
            pads.insert(path.to_owned(), pad);
        }
    }
}

// Wake when a pad is readable, ownership changes, or a Guide/housekeeping
// deadline expires. This also works with no connected controllers.
fn wait_for_input<'a>(
    files: impl ExactSizeIterator<Item = &'a File>,
    wake: &OwnedFd,
    deadline: Option<Instant>,
) {
    let mut fds = Vec::with_capacity(1 + files.len());
    fds.push(PollFd::new(wake, PollFlags::IN));
    fds.extend(files.map(|file| PollFd::new(file, PollFlags::IN)));
    let timeout = deadline.map(|at| {
        Timespec::try_from(at.saturating_duration_since(Instant::now())).unwrap()
    });
    if poll(&mut fds, timeout.as_ref()).is_ok() && fds[0].revents().contains(PollFlags::IN) {
        let mut value = [0u8; 8];
        let _ = retry_on_intr(|| read(wake, &mut value[..]));
    }
}

pub(super) struct Ownership {
    wake: Arc<OwnedFd>,
    mode: Arc<AtomicU8>,
    devices: Arc<Mutex<super::Devices>>,
}

impl Ownership {
    pub(super) fn update<B: Backend>(&self, state: &AnvilState<B>) {
        let mode = if !state.controller_active {
            INACTIVE
        } else if owns_gamepad(state) {
            MENU
        } else if owns_red_gamepad(state) {
            RED
        } else {
            GAME
        };
        self.set_mode(mode);
    }

    fn set_mode(&self, mode: u8) {
        if self.mode.swap(mode, Ordering::AcqRel) != mode {
            // A full eventfd is already readable and will wake the worker.
            let _ = retry_on_intr(|| write(&*self.wake, &1_u64.to_ne_bytes()));
        }
    }

    pub(super) fn update_devices(&self, previous: &mut super::Devices) -> bool {
        let current = self.devices.lock().unwrap();
        if *previous == *current {
            return false;
        }
        previous.clone_from(&current);
        true
    }
}

impl Drop for Ownership {
    fn drop(&mut self) {
        self.set_mode(u8::MAX);
    }
}

pub(super) fn install<B: Backend + 'static>(state: &AnvilState<B>) -> Option<Ownership> {
    let mode = Arc::new(AtomicU8::new(INACTIVE));
    let wake = Arc::new(eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC).ok()?);
    let worker_wake = wake.clone();
    let worker = mode.clone();
    let devices = Arc::new(Mutex::new(super::Devices::default()));
    let inventory = devices.clone();
    let seat = state.seat_name.clone();
    let (send, receive) = channel();
    if let Err(error) = state.handle.insert_source(receive, |event, _, state| {
        if let Event::Msg(action) = event {
            if state.controller_active {
                dispatch(state, action);
            }
        }
    }) {
        tracing::warn!(%error, "Cannot watch native controllers");
        return None;
    }
    thread::spawn(move || {
        let mut pads = HashMap::new();
        let mut receivers = cyclone::Receivers::default();
        let mut next_scan = Instant::now();
        let mut next_report = next_scan;
        let mut status = None;
        loop {
            let now = Instant::now();
            let mode = worker.load(Ordering::Acquire);
            if mode == u8::MAX {
                break;
            }
            if mode == INACTIVE {
                pads.clear();
                receivers = cyclone::Receivers::default();
                if status.take().is_some() {
                    *inventory.lock().unwrap() = super::Devices::default();
                }
                next_scan = now;
                next_report = now;
                wait_for_input(std::iter::empty(), &worker_wake, None);
                continue;
            }
            let scan_due = now >= next_scan;
            if scan_due {
                receivers.scan(&seat, now);
                scan(&mut pads, &seat);
                next_scan = now + Duration::from_secs(2);
            }
            let raw_changed = receivers.poll(now, |action| { let _ = send.send(action); });
            pads.retain(|_, pad| {
                pad.poll(mode, receivers.owns(&pad.hardware), |action| {
                    let _ = send.send(action);
                })
            });
            if scan_due || raw_changed || now >= next_report || status != Some(pads.len()) {
                let update = (
                    pads.values().filter(|pad| pad.gamepad).count(),
                    pads.iter().filter(|(_, pad)| pad.gamepad)
                        .min_by_key(|(path, _)| *path)
                        .and_then(|(_, pad)| pad.battery()),
                );
                *inventory.lock().unwrap() = super::Devices {
                    raw_nodes: {
                        let mut paths: Vec<_> = receivers.active_nodes().cloned().collect();
                        paths.sort_unstable();
                        paths
                    },
                    count: update.0,
                    battery: update.1,
                    capture_keys: pads.iter().filter(|(_, pad)| !pad.capture_keys.is_empty())
                        .filter_map(|(path, pad)| Some((path.file_name()?.to_str()?.to_owned(), pad.capture_keys.clone())))
                        .collect(),
                    ids: {
                        let mut ids: Vec<_> = pads.values().filter(|pad| pad.gamepad).map(Pad::identity).collect();
                        ids.sort_unstable();
                        ids
                    },
                };
                status = Some(pads.len());
                next_report = now + Duration::from_secs(5);
            }
            if pads.values().all(|pad| !pad.more_events) {
                let deadline = pads.values()
                    .flat_map(|pad| [pad.guide.deadline(), pad.share.deadline(), pad.retry_grab])
                    .flatten()
                    .chain(receivers.deadline())
                    .fold(next_report.min(next_scan), Instant::min);
                wait_for_input(pads.values().map(|pad| &pad.file), &worker_wake, Some(deadline));
            }
        }
    });
    Some(Ownership { wake, mode, devices })
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::reexports::rustix::pipe::pipe;

    #[test]
    fn controller_wait_wakes_for_input_and_ownership() {
        let wake = eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC).unwrap();
        let (input, sender) = pipe().unwrap();
        let input = File::from(input);
        write(&sender, &[1]).unwrap();
        let limit = Instant::now() + Duration::from_secs(2);
        wait_for_input(std::iter::once(&input), &wake, Some(limit));
        assert!(Instant::now() < limit);
        // Waiting for input leaves the event in the pad for libevdev to read.
        let mut byte = [0; 1];
        assert_eq!(read(&input, &mut byte[..]).unwrap(), 1);
        write(&wake, &1u64.to_ne_bytes()).unwrap();
        wait_for_input(std::iter::empty(), &wake, Some(limit));
        assert!(Instant::now() < limit);
        let mut value = [0; 8];
        assert_eq!(read(&wake, &mut value[..]), Err(smithay::reexports::rustix::io::Errno::AGAIN));
    }
}
