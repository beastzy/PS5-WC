//! Cyclone 2 receivers can emit an instantaneous Print Screen tap for a held
//! Share button. Report 0x12 exposes the physical state independently.
use super::{hardware, ButtonGesture, PadAction};
use smithay::reexports::{rustix::fs::OFlags, udev};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const SAMPLE: Duration = Duration::from_millis(12);
const HEARTBEAT: Duration = Duration::from_millis(400);
const STALE: Duration = Duration::from_millis(1200);

pub(super) fn receiver(device: &udev::Device) -> bool {
    device.attribute_value("idVendor").is_some_and(|id| id == "3537")
        && device
            .attribute_value("idProduct")
            .is_some_and(|id| id == "100b" || id == "0575")
}

struct Stream {
    file: File,
    hardware: PathBuf,
    next_heartbeat: Instant,
    last_report: Option<Instant>,
    down: Option<bool>,
    share: ButtonGesture,
}

impl Stream {
    fn poll(&mut self, now: Instant, send: &mut impl FnMut(PadAction)) -> io::Result<()> {
        if now >= self.next_heartbeat {
            let mut keepalive = [0; 64];
            keepalive[..2].copy_from_slice(&[0x0f, 0xf2]);
            match self.file.write(&keepalive) {
                Ok(64) => self.next_heartbeat = now + HEARTBEAT,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e),
                Ok(_) => return Err(io::Error::new(io::ErrorKind::WriteZero, "short HID report")),
            }
        }
        if self
            .last_report
            .is_some_and(|last| now.duration_since(last) > STALE)
        {
            self.last_report = None;
            self.down = None;
            self.share.cancel();
        }
        let mut report = [0; 128];
        for _ in 0..128 {
            let size = match self.file.read(&mut report) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(size) => size,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let Some(down) = share_state(&report[..size]) else {
                continue;
            };
            // Idle receivers can send all-zero placeholders without a paired pad.
            if self.last_report.is_none() && !down && report[1..5] == [0; 4] && report[36] == 0 {
                continue;
            }
            self.last_report = Some(now);
            if self.down.replace(down).is_some_and(|old| old != down) {
                if let Some(action) = self.share.button(down, now) {
                    send(action);
                }
            }
        }
        if self
            .last_report
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(100))
        {
            if let Some(action) = self.share.tick(now) {
                send(action);
            }
        }
        Ok(())
    }
}

fn share_state(report: &[u8]) -> Option<bool> {
    (report.len() >= 61 && report[0] == 0x12).then(|| report[60] & 0x02 != 0)
}

#[derive(Default)]
pub(super) struct Receivers {
    streams: HashMap<PathBuf, Stream>,
    next_sample: Option<Instant>,
}

impl Receivers {
    pub(super) fn scan(&mut self, seat: &str, now: Instant) {
        let Ok(mut devices) = udev::Enumerator::new() else {
            return;
        };
        if devices.match_subsystem("hidraw").is_err() {
            return;
        }
        let Ok(devices) = devices.scan_devices() else {
            return;
        };
        for device in devices {
            let Some(node) = device.devnode() else { continue };
            if self.streams.contains_key(node)
                || device
                    .property_value("ID_SEAT")
                    .and_then(|v| v.to_str())
                    .unwrap_or("seat0")
                    != seat
            {
                continue;
            }
            let Some(parent) = hardware(&device).filter(receiver) else {
                continue;
            };
            let Ok(Some(hid)) = device.parent_with_subsystem("hid") else {
                continue;
            };
            let Ok(descriptor) = fs::read(hid.syspath().join("report_descriptor")) else {
                continue;
            };
            // Limit writes to the vendor interface that declares BOTH reports.
            if ![0x12, 0x0f]
                .iter()
                .all(|id| descriptor.windows(2).any(|b| b == [0x85, *id]))
            {
                continue;
            }
            let Ok(file) = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(OFlags::NONBLOCK.bits() as i32)
                .open(node)
            else {
                continue;
            };
            self.streams.insert(
                node.to_owned(),
                Stream {
                    file,
                    hardware: parent.syspath().to_owned(),
                    next_heartbeat: now,
                    last_report: None,
                    down: None,
                    share: ButtonGesture::share(),
                },
            );
            self.next_sample = Some(now);
        }
    }

    pub(super) fn poll(&mut self, now: Instant, mut send: impl FnMut(PadAction)) -> bool {
        let mut changed = false;
        if self.next_sample.is_some_and(|at| now >= at) {
            self.streams.retain(|_, stream| {
                let live = stream.last_report.is_some();
                let connected = stream.poll(now, &mut send).is_ok();
                changed |= live != (connected && stream.last_report.is_some());
                connected
            });
            let interval = if self.streams.values().any(|s| s.last_report.is_some()) {
                SAMPLE
            } else {
                Duration::from_millis(100)
            };
            self.next_sample = (!self.streams.is_empty()).then_some(now + interval);
        }
        changed
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.next_sample
    }

    pub(super) fn active_nodes(&self) -> impl Iterator<Item = &PathBuf> {
        self.streams
            .iter()
            .filter(|(_, stream)| stream.last_report.is_some())
            .map(|(path, _)| path)
    }

    pub(super) fn owns(&self, hardware: &Path) -> bool {
        self.streams
            .values()
            .any(|stream| stream.hardware == hardware && stream.last_report.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::{fd::OwnedFd, unix::net::UnixDatagram},
        time::Duration,
    };

    #[test]
    fn vendor_reports_drive_a_single_action_and_ignore_other_report_ids() {
        let (reader, writer) = UnixDatagram::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let start = Instant::now();
        let mut stream = Stream {
            file: File::from(OwnedFd::from(reader)),
            hardware: PathBuf::new(),
            next_heartbeat: start + Duration::from_secs(10),
            last_report: None,
            down: None,
            share: ButtonGesture::share(),
        };
        let mut actions = Vec::new();
        let mut report = [0; 64];
        report[0] = 0x12;
        report[1] = 1;
        for (ms, id, bits) in [
            (0, 0x12, 0),
            (20, 0x12, 2),
            (40, 0x10, 0),
            (180, 0x12, 0),
            (300, 0x12, 2),
            (1001, 0x12, 2),
            (1040, 0x12, 0),
        ] {
            report[0] = id;
            report[60] = bits;
            writer.send(&report).unwrap();
            stream
                .poll(start + Duration::from_millis(ms), &mut |a| actions.push(a))
                .unwrap();
        }
        assert!(matches!(
            actions.as_slice(),
            [PadAction::Screenshot, PadAction::Record]
        ));
        assert_eq!(share_state(&report[..60]), None);
    }
}
