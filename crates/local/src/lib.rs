//! Terminals on this computer: the user's shell in a pseudo-terminal, or a serial port.
//! Both libraries block, so each session has a reading and a writing thread.

use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{Notify, mpsc};

/// How often the serial reader looks whether the session was closed.
const SERIAL_POLL: Duration = Duration::from_millis(200);
/// Writes waiting for the terminal; a full queue holds the sender back.
const QUEUE: usize = 32;
/// Output bytes waiting to be taken; at this many the reading thread waits (one read over at
/// most).
const HELD: usize = 64 * 1024;

pub struct Session {
    pub input: Input,
    pub output: Output,
}

pub struct Input {
    write: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    shell: Option<Shell>,
}

struct Shell {
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    exited: Arc<AtomicBool>,
}

pub struct Output {
    read: Arc<Buffer>,
    broken: Arc<AtomicBool>,
}

/// What the reading thread has read and `next` has not taken yet.
#[derive(Default)]
struct Buffer {
    held: Mutex<Held>,
    /// For `next`: bytes came, or the reading ended.
    ready: Notify,
    /// For the reading thread: there is room, or nobody takes anything any more.
    room: Condvar,
}

#[derive(Default)]
struct Held {
    bytes: Vec<u8>,
    ended: bool,
    unwanted: bool,
}

impl Buffer {
    fn lock(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for room. `false`: the `Output` is gone.
    fn put(&self, bytes: &[u8]) -> bool {
        let mut held = self
            .room
            .wait_while(self.lock(), |h| h.bytes.len() >= HELD && !h.unwanted)
            .unwrap_or_else(PoisonError::into_inner);
        if held.unwanted {
            return false;
        }
        held.bytes.extend_from_slice(bytes);
        drop(held);
        self.ready.notify_one();
        true
    }
}

/// The reading thread's end: dropped (however the thread ends), the output ends.
struct Reading(Arc<Buffer>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.lock().ended = true;
        self.0.ready.notify_one();
    }
}

impl Output {
    /// All the terminal data there is (at once, as soon as there is any), or `None` when the
    /// shell ended or the port went away. Safe to cancel.
    pub async fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            {
                let mut held = self.read.lock();
                if !held.bytes.is_empty() {
                    let bytes = std::mem::take(&mut held.bytes);
                    self.read.room.notify_one();
                    return Some(bytes);
                }
                if held.ended {
                    return None;
                }
            }
            self.read.ready.notified().await;
        }
    }

    /// After `next` gave `None`: the serial port failed (unplugged), nobody closed it.
    pub fn dropped(&self) -> bool {
        self.broken.load(Ordering::Acquire)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.read.lock().unwanted = true;
        self.read.room.notify_one();
    }
}

impl Input {
    /// `false`: the session is gone.
    /// `&mut`: the pty handle held here is not shared between threads.
    pub async fn send(&mut self, bytes: &[u8]) -> bool {
        self.write.send(bytes.to_vec()).await.is_ok()
    }

    /// A serial line has no window size: nothing to do there.
    pub fn resize(&self, cols: u16, rows: u16) -> bool {
        self.shell
            .as_ref()
            .is_none_or(|s| s.master.resize(size(cols, rows)).is_ok())
    }

    pub fn close(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(mut shell) = self.shell.take()
            && !shell.exited.load(Ordering::Acquire)
        {
            let _ = shell.killer.kill();
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.close();
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols,
        rows,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// The user's own shell, in the home folder. The program and its arguments are never taken
/// from elsewhere; what is typed into it is the page's, like in any terminal.
pub fn shell(cols: u16, rows: u16, term: &str) -> Result<Session, String> {
    let program = if cfg!(windows) {
        "powershell.exe".to_string()
    } else {
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/sh".into())
    };
    let mut command = CommandBuilder::new(program);
    if let Some(home) = std::env::home_dir() {
        command.cwd(home);
    }
    command.env("TERM", term);
    // An AppImage points these into its own mount; programs started in the shell must not see it.
    if std::env::var_os("APPIMAGE").is_some()
        && let Some(mount) = std::env::var_os("APPDIR").filter(|m| !m.is_empty())
    {
        for (name, value) in std::env::vars_os() {
            match without(&value, Path::new(&mount)) {
                Some(rest) if rest.is_empty() => command.env_remove(name),
                Some(rest) => command.env(name, rest),
                None => {}
            }
        }
        command.env_remove("APPDIR");
        command.env_remove("APPIMAGE");
    }
    spawn(command, cols, rows)
}

/// A path list without its entries under `mount`; `None` if it has none.
fn without(value: &OsStr, mount: &Path) -> Option<OsString> {
    let all: Vec<_> = std::env::split_paths(value).collect();
    let kept: Vec<_> = all.iter().filter(|p| !p.starts_with(mount)).collect();
    if kept.len() == all.len() {
        return None;
    }
    Some(std::env::join_paths(kept).unwrap_or_default())
}

fn spawn(command: CommandBuilder, cols: u16, rows: u16) -> Result<Session, String> {
    let fail = |e: &dyn std::fmt::Display| e.to_string();
    let pair = native_pty_system()
        .openpty(size(cols, rows))
        .map_err(|e| fail(&e))?;
    let read = pair.master.try_clone_reader().map_err(|e| fail(&e))?;
    let write = pair.master.take_writer().map_err(|e| fail(&e))?;
    let mut child = pair.slave.spawn_command(command).map_err(|e| fail(&e))?;
    // Ours must go, or reading never ends when the shell does.
    drop(pair.slave);
    let killer = child.clone_killer();
    let exited = Arc::new(AtomicBool::new(false));
    let waited = exited.clone();
    thread::spawn(move || {
        let _ = child.wait();
        waited.store(true, Ordering::Release);
    });
    let shell = Shell {
        master: pair.master,
        killer,
        exited,
    };
    // A shell's end reads as an error on Linux: never "dropped".
    Ok(pump(read, write, Some(shell), false))
}

/// A serial line, 8 data bits, no parity, 1 stop bit, no flow control.
pub fn serial(port: &str, baud: u32) -> Result<Session, String> {
    let read = serialport::new(port, baud)
        .timeout(SERIAL_POLL)
        .open()
        .map_err(|e| e.to_string())?;
    let write = read.try_clone().map_err(|e| e.to_string())?;
    Ok(pump(Box::new(read), Box::new(write), None, true))
}

/// The serial ports this computer has now.
pub fn serial_ports() -> Vec<String> {
    let mut ports: Vec<String> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.port_name)
        .filter(|p| !empty_uart(p))
        .collect();
    ports.sort();
    ports.dedup();
    ports
}

/// Linux lists 32 `ttyS` ports whether or not a chip is behind them; the kernel says
/// type 0 for those without one.
fn empty_uart(port: &str) -> bool {
    cfg!(target_os = "linux")
        && port.strip_prefix("/dev/").is_some_and(|name| {
            std::fs::read_to_string(format!("/sys/class/tty/{name}/type"))
                .is_ok_and(|t| t.trim() == "0")
        })
}

fn pump(
    mut read: Box<dyn Read + Send>,
    mut write: Box<dyn Write + Send>,
    shell: Option<Shell>,
    failures_drop: bool,
) -> Session {
    let output = Arc::new(Buffer::default());
    let reading = Reading(output.clone());
    let (in_tx, mut in_rx) = mpsc::channel::<Vec<u8>>(QUEUE);
    let stop = Arc::new(AtomicBool::new(false));
    let broken = Arc::new(AtomicBool::new(false));
    let (stopped, failed) = (stop.clone(), broken.clone());
    thread::spawn(move || {
        let mut buf = vec![0u8; 16 * 1024];
        while !stopped.load(Ordering::Acquire) {
            match read.read(&mut buf) {
                Ok(n) if n > 0 => {
                    if !reading.0.put(&buf[..n]) {
                        break;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                _ => {
                    failed.store(failures_drop, Ordering::Release);
                    break;
                }
            }
        }
    });
    thread::spawn(move || {
        while let Some(bytes) = in_rx.blocking_recv() {
            if write
                .write_all(&bytes)
                .and_then(|()| write.flush())
                .is_err()
            {
                break;
            }
        }
    });
    Session {
        input: Input {
            write: in_tx,
            stop,
            shell,
        },
        output: Output {
            read: output,
            broken,
        },
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serialport::SerialPort as _;

    async fn read_until(out: &mut Output, needle: &str) -> String {
        let mut seen = String::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !seen.contains(needle) {
                let chunk = out.next().await.expect("ended early");
                seen.push_str(&String::from_utf8_lossy(&chunk));
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {needle:?} in {seen:?}"));
        seen
    }

    async fn ended(out: &mut Output) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while out.next().await.is_some() {}
        })
        .await
        .expect("the session ends");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_shell_takes_input_is_resized_and_ends() {
        let mut s = spawn(CommandBuilder::new("/bin/sh"), 80, 24).unwrap();
        assert!(s.input.resize(100, 30));
        assert!(s.input.send(b"echo size=$(stty size); exit\n").await);
        read_until(&mut s.output, "size=30 100").await;
        ended(&mut s.output).await;
        assert!(!s.output.dropped());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn closing_ends_a_running_shell() {
        let mut s = spawn(CommandBuilder::new("/bin/sh"), 80, 24).unwrap();
        s.input.close();
        ended(&mut s.output).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_serial_line_carries_bytes_both_ways_and_stops_on_close() {
        let (mut device, port) = serialport::TTYPort::pair().unwrap();
        let name = port.name().unwrap();
        // The pair's own end is opened exclusively.
        drop(port);
        // macOS refuses to set a speed on a pseudo terminal; 0 leaves it alone.
        let baud = if cfg!(target_os = "macos") { 0 } else { 9600 };
        let mut s = serial(&name, baud).unwrap();
        assert!(s.input.send(b"ping").await);
        device.set_timeout(Duration::from_secs(5)).unwrap();
        let mut got = [0u8; 4];
        device.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ping");
        device.write_all(b"pong").unwrap();
        read_until(&mut s.output, "pong").await;
        s.input.close();
        ended(&mut s.output).await;
        assert!(!s.output.dropped());
    }

    #[cfg(unix)]
    #[test]
    fn nothing_from_the_appimage_mount_reaches_the_shell() {
        let mount = Path::new("/tmp/.mount_x");
        let only = |v: &str| without(OsStr::new(v), mount);
        assert_eq!(
            only("/tmp/.mount_x/usr/bin:/usr/bin"),
            Some("/usr/bin".into())
        );
        assert_eq!(only("/tmp/.mount_x/usr/lib"), Some("".into()));
        assert_eq!(only("/usr/bin:/bin"), None);
        assert_eq!(only("/tmp/.mount_xy/bin"), None);
    }

    /// Gives `left` numbered bytes, `step` at a time.
    struct Source {
        at: usize,
        left: usize,
        step: usize,
        /// Held while the reading thread runs.
        _alive: std::sync::mpsc::Sender<()>,
    }

    impl Read for Source {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.step.min(self.left).min(buf.len());
            for b in &mut buf[..n] {
                *b = (self.at % 251) as u8;
                self.at += 1;
            }
            self.left -= n;
            Ok(n)
        }
    }

    fn source(left: usize, step: usize) -> (Session, std::sync::mpsc::Receiver<()>) {
        let (alive, ended) = std::sync::mpsc::channel();
        let read = Source {
            at: 0,
            left,
            step,
            _alive: alive,
        };
        let s = pump(Box::new(read), Box::new(std::io::sink()), None, false);
        (s, ended)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn output_arrives_whole_and_in_order_in_bounded_pieces() {
        let total = 3 * HELD + 7;
        for step in [57, 16 * 1024] {
            let (mut s, reader) = source(total, step);
            let mut got = Vec::new();
            while let Some(chunk) = s.output.next().await {
                assert!(chunk.len() < HELD + 16 * 1024, "{}", chunk.len());
                got.extend(chunk);
                // A slow receiver: the buffer fills.
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(got.len(), total);
            assert!(got.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8));
            // Only the end of the thread disconnects the channel.
            assert!(reader.recv_timeout(Duration::from_secs(5)).is_err());
        }
    }

    #[test]
    fn a_reader_held_back_ends_when_the_output_goes() {
        let (s, reader) = source(usize::MAX, 16 * 1024);
        while s.output.read.lock().bytes.len() < HELD {
            thread::yield_now();
        }
        drop(s.output);
        assert_eq!(
            reader.recv_timeout(Duration::from_secs(5)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_missing_port_is_an_error() {
        assert!(serial("/dev/no-such-port", 9600).is_err());
    }
}
