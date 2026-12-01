//! Check the installed channel outside the compositor event loop.
use std::{process::Command, thread, time::Duration};

use super::{channel, AnvilState, Backend, Event};

pub(super) fn install<B: Backend + 'static>(state: &mut AnvilState<B>) {
    let root = &state.home.root;
    if std::env::var("CONSOLE_DE_WAYLAND_MODE").as_deref() != Ok("native")
        || !root.join("state/update-source.json").is_file()
    {
        return;
    }
    let helper = root.join("bin/ps5-wc-updates");
    let (send, receive) = channel::<String>();
    if state
        .handle
        .insert_source(receive, |event, _, state| {
            if let Event::Msg(message) = event {
                state.home.record_notification(&message);
            }
        })
        .is_err()
    {
        return;
    }
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(30));
        let mut last_notice = String::new();
        loop {
            let result = Command::new(&helper).args(["check", "--quiet"]).output();
            let success = result.as_ref().is_ok_and(|out| out.status.success());
            if let Ok(out) = result {
                if success {
                    let message = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    if !message.is_empty() && message != last_notice && send.send(message.clone()).is_err() {
                        break;
                    }
                    last_notice = message;
                }
            }
            // Retry a transient network failure without polling on the frame path.
            thread::sleep(Duration::from_secs(if success { 6 * 3600 } else { 15 * 60 }));
        }
    });
}
