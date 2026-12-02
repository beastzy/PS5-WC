//! Masked password entry with a small controller-friendly keyboard.
use std::{
    fmt,
    io::Write,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use cairo::Context;

use super::{label, rounded, Align, Keysym, Layout, Rect, DESIGN_WIDTH};

const LOWER: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"];
const UPPER: [&str; 4] = ["1234567890", "QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"];
const SYMBOLS: [&str; 4] = ["!@#$%^&*()", "`~-_=+[]{}", "\\|;:'\"<>,.", "/?"];
const ACTIONS: [&str; 6] = ["Shift", "Symbols", "Space", "Delete", "Cancel", "Unlock"];

#[derive(Default)]
struct Secret(Vec<u8>);

impl Secret {
    fn push(&mut self, character: char) {
        if self.0.is_empty() && self.0.capacity() == 0 {
            self.0.reserve_exact(512);
        }
        if self.0.len() + character.len_utf8() <= 512 && !character.is_control() {
            let mut utf8 = [0; 4];
            self.0
                .extend_from_slice(character.encode_utf8(&mut utf8).as_bytes());
            wipe(&mut utf8);
        }
    }

    fn pop(&mut self) {
        let char_start = self.0.iter().rposition(|b| b & 0xc0 != 0x80);
        if let Some(start) = char_start {
            wipe(&mut self.0[start..]);
            self.0.truncate(start);
        }
    }
}

fn wipe(buffer: &mut [u8]) {
    for byte in buffer {
        // Keep the wipe observable even when the compiler can see the allocation is about to be freed.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

pub(super) enum Action {
    Edit,
    Unlock,
    Cancel,
    Ignore,
}

pub(in crate::home) struct Password {
    connection: UnixStream,
    canceled: Arc<AtomicBool>,
    secret: Secret,
    row: usize,
    column: usize,
    shifted: bool,
    symbols: bool,
    keyboard_focus: bool,
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password { masked }")
    }
}

impl Password {
    pub(super) fn new(connection: UnixStream, canceled: Arc<AtomicBool>) -> Self {
        Self {
            connection,
            canceled,
            secret: Secret::default(),
            row: 1,
            column: 0,
            shifted: false,
            symbols: false,
            keyboard_focus: false,
        }
    }

    fn keys(&self) -> [&str; 4] {
        if self.symbols {
            SYMBOLS
        } else if self.shifted {
            UPPER
        } else {
            LOWER
        }
    }

    fn key_count(&self, row: usize) -> usize {
        self.keys().get(row).map_or(ACTIONS.len(), |keys| keys.len())
    }

    fn key_rect(&self, layout: Layout, row: usize, col: usize) -> Rect {
        let w = if row == LOWER.len() { 176. } else { 106. };
        let left = (DESIGN_WIDTH - (w + 10.) * self.key_count(row) as f64 + 10.) / 2.;
        Rect(
            left + col as f64 * (w + 10.),
            layout.height / 2. + layout.y(-94. + row as f64 * 83.),
            w,
            layout.y(72.),
        )
    }

    fn activate(&mut self) -> Action {
        if let Some(keys) = self.keys().get(self.row) {
            self.secret.push(keys.as_bytes()[self.column] as char);
            self.shifted = false;
        } else {
            match ACTIONS[self.column] {
                "Shift" => {
                    self.symbols = false;
                    self.shifted = !self.shifted;
                }
                "Symbols" => self.symbols = !self.symbols,
                "Space" => self.secret.push(' '),
                "Delete" => self.secret.pop(),
                "Cancel" => return Action::Cancel,
                "Unlock" => return Action::Unlock,
                _ => return Action::Ignore,
            }
        }
        Action::Edit
    }

    pub(super) fn press(&mut self, sym: Keysym, controller: bool, layout: Layout) -> Action {
        match sym {
            Keysym::Escape => Action::Cancel,
            Keysym::Return | Keysym::KP_Enter if controller || self.keyboard_focus => self.activate(),
            Keysym::Return | Keysym::KP_Enter => Action::Unlock,
            Keysym::BackSpace => {
                self.keyboard_focus = false;
                self.secret.pop();
                Action::Edit
            }
            Keysym::Left | Keysym::Right => {
                self.keyboard_focus = true;
                self.column = if sym == Keysym::Left {
                    self.column.saturating_sub(1)
                } else {
                    (self.column + 1).min(self.key_count(self.row) - 1)
                };
                Action::Edit
            }
            Keysym::Up | Keysym::Down => {
                self.keyboard_focus = true;
                let Rect(x, _, w, _) = self.key_rect(layout, self.row, self.column);
                self.row = if sym == Keysym::Up {
                    self.row.saturating_sub(1)
                } else {
                    (self.row + 1).min(4)
                };
                self.column = (0..self.key_count(self.row))
                    .min_by(|&a, &b| {
                        let distance = |col| {
                            let Rect(left, _, width, _) = self.key_rect(layout, self.row, col);
                            (x + w / 2. - left - width / 2.).abs()
                        };
                        distance(a).total_cmp(&distance(b))
                    })
                    .unwrap_or(0);
                Action::Edit
            }
            _ if !controller => {
                if let Some(ch) = sym.key_char().filter(|ch| !ch.is_control()) {
                    self.keyboard_focus = false;
                    self.secret.push(ch);
                    Action::Edit
                } else {
                    Action::Ignore
                }
            }
            _ => Action::Ignore,
        }
    }

    pub(super) fn click(&mut self, layout: Layout, x: f64, y: f64) -> Action {
        for row in 0..=LOWER.len() {
            if let Some(col) =
                (0..self.key_count(row)).find(|&col| self.key_rect(layout, row, col).contains(x, y))
            {
                self.keyboard_focus = true;
                self.row = row;
                self.column = col;
                return self.activate();
            }
        }
        Action::Ignore
    }

    pub(super) fn finish(mut self, cancel: bool) {
        if cancel {
            self.canceled.store(true, Ordering::Release);
        } else {
            let _ = self
                .connection
                .write_all(b"+")
                .and_then(|_| self.connection.write_all(&self.secret.0))
                .and_then(|_| self.connection.write_all(b"\n"));
        }
        let _ = self.connection.shutdown(Shutdown::Both);
    }

    pub(super) fn paint(&self, cr: &Context, layout: Layout) -> Result<(), cairo::Error> {
        let center = DESIGN_WIDTH / 2.;
        let mid = layout.height / 2.;
        let white = (0.98, 0.98, 1.);
        rounded(
            cr,
            center - 650.,
            mid - layout.y(400.),
            1300.,
            layout.y(775.),
            28.,
        );
        cr.set_source_rgb(0.09, 0.10, 0.13);
        cr.fill_preserve()?;
        cr.set_line_width(2.);
        cr.set_source_rgba(1., 1., 1., 0.48);
        cr.stroke()?;
        label(
            cr,
            "Authentication required",
            (center, mid - layout.y(305.)),
            50.,
            600,
            white,
            Align::Center,
        );
        label(
            cr,
            "Enter your system password to continue updating PS5-WC.",
            (center, mid - layout.y(242.)),
            32.,
            400,
            (0.77, 0.80, 0.86),
            Align::Center,
        );

        rounded(cr, center - 400., mid - layout.y(203.), 800., layout.y(72.), 17.);
        cr.set_source_rgba(1., 1., 1., if self.keyboard_focus { 0.51 } else { 0.92 });
        cr.stroke()?;
        let count = self.secret.0.iter().filter(|b| *b & 0xc0 != 0x80).count();
        let mask = if count > 28 {
            format!("…{}", "•".repeat(28))
        } else {
            "•".repeat(count)
        };
        label(
            cr,
            &mask,
            (center, mid - layout.y(153.)),
            37.,
            500,
            white,
            Align::Center,
        );

        let keys = self.keys();
        for row in 0..=LOWER.len() {
            for col in 0..self.key_count(row) {
                let Rect(x, y, w, h) = self.key_rect(layout, row, col);
                let caption = if row == LOWER.len() {
                    if self.symbols && col == 1 {
                        "ABC"
                    } else {
                        ACTIONS[col]
                    }
                } else {
                    &keys[row][col..col + 1]
                };
                let selected = self.keyboard_focus && self.row == row && self.column == col;
                rounded(cr, x, y, w, h, 10.);
                cr.set_line_width(if selected { 4. } else { 1.5 });
                cr.set_source_rgba(1., 1., 1., if selected { 1. } else { 0.55 });
                cr.stroke()?;
                label(
                    cr,
                    caption,
                    (x + w / 2., y + h / 2. + layout.y(12.)),
                    30.,
                    500,
                    white,
                    Align::Center,
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn password_is_masked_and_sent_only_after_unlock() {
        let (connection, mut helper) = UnixStream::pair().unwrap();
        let layout = Layout { height: 1800. };
        let mut pass = Password::new(connection, Arc::new(AtomicBool::new(false)));
        pass.press(Keysym::a, false, layout);
        pass.press(Keysym::b, false, layout);
        pass.press(Keysym::BackSpace, false, layout);
        assert!(!format!("{pass:?}").contains("ab"));
        let action = pass.press(Keysym::Return, false, layout);
        assert!(matches!(action, Action::Unlock));
        pass.finish(false);
        let mut received = Vec::new();
        helper.read_to_end(&mut received).unwrap();
        assert_eq!(received, b"+a\n");
    }
}
