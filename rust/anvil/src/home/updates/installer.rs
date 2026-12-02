//! Run the updater without a terminal and forward authorized sudo prompts.
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use smithay::reexports::{
    calloop::channel::Sender,
    rustix::{
        net::sockopt::socket_peercred,
        process::{getsid, getuid, setsid, Pid},
    },
};

use super::{Operation, LOGIN_MANAGER_HELPER};

#[derive(Debug)]
pub(super) enum Event {
    Progress(u8),
    Password(UnixStream, Arc<AtomicBool>),
    Finished(bool, bool),
}

struct SocketDir(PathBuf);

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("askpass"));
        let _ = fs::remove_dir(&self.0);
    }
}

fn socket_dir() -> io::Result<SocketDir> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No runtime directory"))?;
    let path = PathBuf::from(runtime).join(format!("ps5-wc-up-{:016x}", rand::random::<u64>()));
    DirBuilder::new().mode(0o700).create(&path)?;
    Ok(SocketDir(path))
}

pub(super) fn run(root: PathBuf, operation: Operation, send: Sender<Event>) {
    thread::spawn(move || {
        let canceled = Arc::new(AtomicBool::new(false));
        let result = apply(&root, operation, &send, &canceled);
        if let Err(error) = &result {
            tracing::warn!(%error, "Could not run the updater");
        }
        let _ = send.send(Event::Finished(
            result.unwrap_or(false),
            canceled.load(Ordering::Acquire),
        ));
    });
}

fn apply(root: &Path, operation: Operation, send: &Sender<Event>, canceled: &Arc<AtomicBool>) -> io::Result<bool> {
    let directory = socket_dir()?;
    let path = directory.0.join("askpass");
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    let (mut command, log_file) = match operation {
        Operation::Update(revision) => {
            let mut command = Command::new(root.join("bin/ps5-wc-updates"));
            command.args(["apply", &revision]);
            (command, "state/update.log")
        }
        Operation::LoginManager(manager) => {
            let mut command = Command::new("/usr/bin/sudo");
            command.args(["-A", "--", LOGIN_MANAGER_HELPER, "switch", manager])
                .env("SUDO_ASKPASS", root.join("bin/ps5-wc-askpass"));
            (command, "state/login-manager.log")
        }
    };
    fs::create_dir_all(root.join("state"))?;
    let mut log = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(root.join(log_file))?;
    command
        .current_dir(root)
        .env("PS5_WC_UPDATE_SOCKET", &path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(log.try_clone()?);
    // setsid is async-signal-safe. Other processes cannot join this new session.
    unsafe {
        command.pre_exec(|| setsid().map(|_| ()).map_err(Into::into));
    }
    let mut child = command.spawn()?;
    // Only the fresh updater's session can request a password.
    let session = Pid::from_raw(child.id() as i32);
    let output = child.stdout.take().expect("updater stdout was piped");
    let messages = send.clone();
    let reader = thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let progress = line
                .strip_prefix("PS5WC_PROGRESS ")
                .and_then(|value| value.parse::<u8>().ok())
                .filter(|&value| value <= 99);
            if let Some(value) = progress {
                let _ = messages.send(Event::Progress(value));
            } else {
                let _ = writeln!(log, "{line}");
            }
        }
    });

    let result = loop {
        if let Some(status) = child.try_wait()? {
            break status.success();
        }
        match listener.accept() {
            Ok((connection, _))
                if allowed_peer(&connection, session) && !canceled.load(Ordering::Acquire) =>
            {
                connection.set_write_timeout(Some(Duration::from_millis(100)))?;
                if send.send(Event::Password(connection, canceled.clone())).is_err() {
                    canceled.store(true, Ordering::Release);
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(45));
            }
            Err(error) => return Err(error),
        }
    };
    let _ = reader.join();
    Ok(result)
}

fn allowed_peer(connection: &UnixStream, session: Option<Pid>) -> bool {
    socket_peercred(connection)
        .is_ok_and(|peer| peer.uid == getuid() && session.is_some() && getsid(Some(peer.pid)).ok() == session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::reexports::rustix::process::getpid;

    #[test]
    fn updater_requires_an_explicit_password_response() {
        use std::os::unix::fs::PermissionsExt;

        let root = socket_dir().unwrap();
        let bin = root.0.join("bin");
        fs::create_dir(&bin).unwrap();
        fs::create_dir(root.0.join("state")).unwrap();
        let updater = bin.join("ps5-wc-updates");
        let askpass = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bin/ps5-wc-askpass");
        fs::write(&updater, format!(
            "#!/bin/sh\nset -eu\nprintf 'PS5WC_PROGRESS 65\\n'\nanswer=$(python3 '{}' )\ntest \"$answer\" = 'fixture value'\n",
            askpass.display()
        )).unwrap();
        fs::set_permissions(&updater, fs::Permissions::from_mode(0o700)).unwrap();

        let (send, receive) = smithay::reexports::calloop::channel::channel();
        run(root.0.clone(), Operation::Update("fixture".into()), send);
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let mut progress = false;
        let mut password = false;
        let mut finished = false;
        while std::time::Instant::now() < end {
            match receive.try_recv() {
                Ok(Event::Progress(65)) => progress = true,
                Ok(Event::Password(mut connection, _)) => {
                    password = true;
                    connection.write_all(b"+fixture value\n").unwrap();
                }
                Ok(Event::Finished(true, false)) => {
                    finished = true;
                    break;
                }
                Ok(Event::Finished(..)) => break,
                _ => thread::sleep(Duration::from_millis(15)),
            }
        }
        assert!(progress && password && finished);
        assert!(!fs::read_to_string(root.0.join("state/update.log"))
            .unwrap()
            .contains("fixture value"));
        fs::remove_dir_all(&root.0).unwrap();
    }

    #[test]
    fn askpass_refuses_connections_from_a_different_session() {
        let (connection, _peer) = UnixStream::pair().unwrap();
        let session = getsid(None).unwrap();
        assert!(allowed_peer(&connection, Some(session)));
        let different = if getpid() != session { getpid() } else { Pid::INIT };
        assert!(!allowed_peer(&connection, Some(different)));
        assert!(!allowed_peer(&connection, None));
    }
}
