//! Runs `stav` on a pseudoterminal and waits for what it writes.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use nix::pty::openpty;
use nix::sys::signal::{Signal, kill};
use nix::sys::termios::{ControlFlags, InputFlags, LocalFlags, OutputFlags, tcgetattr};
use nix::unistd::Pid;

/// How long a test waits for an output, which only a failure reaches.
pub(crate) const LIMIT: Duration = Duration::from_secs(120);

/// The settings of a terminal that a program can change.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Mode {
    input: InputFlags,
    output: OutputFlags,
    control: ControlFlags,
    local: LocalFlags,
    characters: Vec<u8>,
}

/// A running command and what it wrote to its terminal.
pub(crate) struct Terminal {
    child: Child,
    master: File,
    output: Receiver<Vec<u8>>,
    unread: String,
}

impl Terminal {
    /// Starts `stav` in `dir` with `args`, with its standard streams on a new
    /// terminal, after `setup` changed the command.
    pub(crate) fn start(dir: &Path, args: &[&str], setup: impl FnOnce(&mut Command)) -> Self {
        let pty = openpty(None, None).expect("a pseudoterminal opens");
        let share = || pty.slave.try_clone().expect("the terminal can be shared");
        let (input, errors) = (share(), share());
        let mut command = Command::new(env!("CARGO_BIN_EXE_stav"));
        command
            .args(args)
            .current_dir(dir)
            .env("HOME", dir.join("home"))
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_STATE_HOME", dir.join("state"))
            .stdin(input)
            .stdout(pty.slave)
            .stderr(errors);
        setup(&mut command);
        let child = command.spawn().expect("the stav binary starts");
        let (send, output) = mpsc::channel();
        let master = File::from(pty.master);
        let mut reader = master.try_clone().expect("the terminal can be shared");
        thread::spawn(move || {
            let mut block = [0; 4096];
            while let Ok(len @ 1..) = reader.read(&mut block) {
                if send.send(block[..len].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            master,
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

    /// Types `text` on the terminal.
    #[allow(dead_code, reason = "a command that only prints reads no keys")]
    pub(crate) fn send(&mut self, text: &str) {
        self.master
            .write_all(text.as_bytes())
            .expect("the terminal takes input");
    }

    /// Returns the mode that the terminal is in.
    #[allow(dead_code, reason = "a command that only prints keeps the mode")]
    pub(crate) fn mode(&self) -> Mode {
        let found = tcgetattr(&self.master).expect("the terminal has a mode");
        Mode {
            input: found.input_flags,
            output: found.output_flags,
            control: found.control_flags,
            local: found.local_flags,
            // Some C libraries leave the characters after these uninitialized.
            characters: found.control_chars[..17].to_vec(),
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
    pub(crate) fn finish(&mut self) -> (ExitStatus, String) {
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
