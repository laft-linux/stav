//! Runs `stav` on a pseudoterminal and waits for what it writes.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use nix::pty::openpty;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

/// How long a test waits for an output, which only a failure reaches.
const LIMIT: Duration = Duration::from_secs(120);

/// A running command and what it wrote to its terminal.
pub(crate) struct Terminal {
    child: Child,
    output: Receiver<Vec<u8>>,
    unread: String,
}

impl Terminal {
    /// Starts `stav` in `dir` with `args`, with standard output and standard
    /// error on a new terminal, after `setup` changed the command.
    pub(crate) fn start(dir: &Path, args: &[&str], setup: impl FnOnce(&mut Command)) -> Self {
        let pty = openpty(None, None).expect("a pseudoterminal opens");
        let errors = pty.slave.try_clone().expect("the terminal can be shared");
        let mut command = Command::new(env!("CARGO_BIN_EXE_stav"));
        command
            .args(args)
            .current_dir(dir)
            .env("HOME", dir.join("home"))
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .stdout(pty.slave)
            .stderr(errors);
        setup(&mut command);
        let child = command.spawn().expect("the stav binary starts");
        let (send, output) = mpsc::channel();
        let mut master = File::from(pty.master);
        thread::spawn(move || {
            let mut block = [0; 4096];
            while let Ok(len @ 1..) = master.read(&mut block) {
                if send.send(block[..len].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            output,
            unread: String::new(),
        }
    }

    /// Waits until the command wrote `text`, and returns what it wrote before.
    pub(crate) fn wait_for(&mut self, text: &str) -> String {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(at) = self.unread.find(text) {
                let rest = self.unread.split_off(at + text.len());
                let mut before = std::mem::replace(&mut self.unread, rest);
                before.truncate(at);
                return before;
            }
            if let Err(error) = self.read(deadline) {
                panic!("no `{text}` ({error}) in: {}", self.unread);
            }
        }
    }

    /// Sends `signal` to the command.
    pub(crate) fn signal(&self, signal: Signal) {
        let pid = i32::try_from(self.child.id()).expect("a process ID fits");
        kill(Pid::from_raw(pid), signal).expect("the command runs");
    }

    /// Waits until the command ends, which closes its terminal, and returns
    /// its status and what it wrote since the last text that was waited for.
    ///
    /// A command ignores a signal that the test run was started to ignore,
    /// and then this fails.
    pub(crate) fn finish(mut self) -> (ExitStatus, String) {
        let deadline = Instant::now() + LIMIT;
        loop {
            match self.read(deadline) {
                Ok(()) => {}
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    panic!(
                        "the command goes on, perhaps because the tests run with a signal ignored, after: {}",
                        self.unread
                    )
                }
            }
        }
        let status = self.child.wait().expect("the command can be waited for");
        (status, std::mem::take(&mut self.unread))
    }

    fn read(&mut self, deadline: Instant) -> Result<(), RecvTimeoutError> {
        let left = deadline.saturating_duration_since(Instant::now());
        let block = self.output.recv_timeout(left)?;
        let block = String::from_utf8_lossy(&block).replace('\r', "");
        self.unread.push_str(&block);
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
