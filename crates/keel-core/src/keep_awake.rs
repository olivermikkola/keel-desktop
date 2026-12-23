//! Keeps the computer from falling asleep by itself while a job works.
//!
//! Nothing is installed or changed for good. The hold ends when the guard is
//! dropped, and also when Keel quits or crashes. The screen may still turn off,
//! and closing a laptop's lid still puts it to sleep.

/// Holds the computer awake until it is dropped.
pub struct KeepAwake(#[allow(dead_code)] platform::Hold);

impl KeepAwake {
    /// `None` when this computer has no way to do it; the job runs anyway.
    pub fn start() -> Option<Self> {
        match platform::hold() {
            Ok(hold) => Some(Self(hold)),
            Err(error) => {
                eprintln!("Could not keep the computer awake for a job: {error}");
                None
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::process::{Child, Stdio};

    pub struct Hold(Child);

    impl Drop for Hold {
        fn drop(&mut self) {
            // Closing the pipe ends `cat`, and with it the hold. `kill` is for
            // macOS, whose tool does not read the pipe.
            drop(self.0.stdin.take());
            #[cfg(target_os = "macos")]
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub fn hold() -> io::Result<Hold> {
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = crate::appimage::std_command("/usr/bin/caffeinate");
            // -w: ends with Keel, even if Keel crashes.
            command.args(["-i", "-w", &std::process::id().to_string()]);
            command
        };
        #[cfg(not(target_os = "macos"))]
        let mut command = {
            let mut command = crate::appimage::std_command("systemd-inhibit");
            // `cat` ends when Keel's end of the pipe closes, however Keel ends.
            command.args([
                "--what=idle:sleep",
                "--who=Keel",
                "--why=A Keelbot job is running",
                "--mode=block",
                "cat",
            ]);
            command
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Hold)
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::sync::mpsc;

    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    /// Windows ties the request to a thread, so one thread waits for the end.
    pub struct Hold(#[allow(dead_code)] mpsc::Sender<()>);

    pub fn hold() -> io::Result<Hold> {
        let (end, ended) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("keel-keep-awake".to_string())
            .spawn(move || {
                // SAFETY: takes flags by value and only affects this thread.
                unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                // Returns when the guard is dropped.
                let _ = ended.recv();
                // SAFETY: as above; this gives the request back.
                unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            })?;
        Ok(Hold(end))
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    pub struct Hold;

    pub fn hold() -> std::io::Result<Hold> {
        Err(std::io::Error::other("not supported on this system"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holding_and_letting_go_never_hangs() {
        // Without systemd there is nothing to hold; a job must not care.
        let started = std::time::Instant::now();
        drop(KeepAwake::start());
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }
}
