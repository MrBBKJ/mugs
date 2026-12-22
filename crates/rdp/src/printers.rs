//! Printers of this computer on the server (MS-RDPEPC). The server renders with [`DRIVER`], so
//! a job is a PDF: it is collected in memory and, once closed, handed to CUPS' `lp`.
//! Every job that is lost on the way is reported by its printer's name.

use std::collections::HashMap;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ironrdp_rdpdr::pdu::RdpdrPdu;
use ironrdp_rdpdr::pdu::efs::{
    DeviceCloseResponse, DeviceCreateResponse, DeviceIoRequest, DeviceIoResponse,
    DeviceWriteResponse, Information, MajorFunction, MinorFunction, NtStatus, PrinterIoRequest,
};
use ironrdp_svc::SvcMessage;
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedSender;

use crate::drives::refused;

/// The server's printer driver for all of them.
pub const DRIVER: &str = "Microsoft Print to PDF";
/// Jobs in memory at once: being received, or still with `lp`.
const MAX_OPEN: usize = 4;
/// Their bytes together.
const MAX_BYTES: usize = 128 * 1024 * 1024;
/// Jobs of one session.
const MAX_JOBS: usize = 100;
/// `lp` only hands the document to CUPS.
const LP_TIME: Duration = Duration::from_secs(60);

/// The command that takes a job; the queue and the options follow.
pub fn lp() -> Vec<String> {
    vec!["/usr/bin/lp".into()]
}

/// The limits' counters, kept over a reconnect.
#[derive(Clone, Default)]
pub struct Budget {
    open: Arc<AtomicUsize>,
    bytes: Arc<AtomicUsize>,
    jobs: Arc<AtomicUsize>,
}

impl Budget {
    /// Lets jobs that `lp` still takes finish before the process ends.
    pub fn wait(&self, at_most: Duration) {
        let end = Instant::now() + at_most;
        while self.open.load(Ordering::Acquire) > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Holds its place in the [`Budget`]; dropped unprinted, it is reported.
struct Job {
    printer: String,
    data: Vec<u8>,
    budget: Budget,
    failed: UnboundedSender<String>,
    printed: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.budget
            .bytes
            .fetch_sub(self.data.len(), Ordering::AcqRel);
        self.budget.open.fetch_sub(1, Ordering::AcqRel);
        if !self.printed {
            let _ = self.failed.send(std::mem::take(&mut self.printer));
        }
    }
}

pub struct Printers {
    /// CUPS queues, the default one first.
    names: Vec<String>,
    /// Device id of the first; the others follow.
    first: u32,
    lp: Vec<String>,
    /// Open jobs by device and file id.
    jobs: Mutex<HashMap<(u32, u32), Job>>,
    next: AtomicU32,
    /// Answers to requests that never reach the channel.
    refusals: Mutex<Vec<SvcMessage>>,
    ready: Arc<Notify>,
    locked: Arc<AtomicBool>,
    budget: Budget,
    failed: UnboundedSender<String>,
}

impl std::fmt::Debug for Printers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Printers")
            .field("names", &self.names)
            .finish_non_exhaustive()
    }
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Printers {
    /// `None` when there is no printer to share.
    pub fn new(
        names: &[String],
        first: u32,
        lp: Vec<String>,
        ready: Arc<Notify>,
        locked: Arc<AtomicBool>,
        budget: Budget,
        failed: UnboundedSender<String>,
    ) -> Option<Arc<Printers>> {
        (!names.is_empty()).then(|| {
            Arc::new(Printers {
                names: names.to_vec(),
                first,
                lp,
                jobs: Mutex::default(),
                next: AtomicU32::new(1),
                refusals: Mutex::default(),
                ready,
                locked,
                budget,
                failed,
            })
        })
    }

    /// Device id and name of each, for the announcement.
    pub fn announced(&self) -> impl Iterator<Item = (u32, &String)> {
        (self.first..).zip(&self.names)
    }

    fn name(&self, device: u32) -> Option<&String> {
        self.names.get(device.checked_sub(self.first)? as usize)
    }

    /// Open jobs are dropped: a new sequence, a lock, or a request lost unread.
    pub fn drop_jobs(&self) {
        held(&self.jobs).clear();
    }

    pub fn reset(&self) {
        self.drop_jobs();
        held(&self.refusals).clear();
    }

    pub fn take(&self) -> Vec<SvcMessage> {
        std::mem::take(&mut *held(&self.refusals))
    }

    /// A request that cannot be processed (`message`: an RDPDR PDU, or its beginning): its
    /// job is dropped whole, and the server gets an answer.
    pub fn refuse(&self, message: &[u8]) {
        let word = |i: usize| {
            message
                .get(i..i + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        // RDPDR_CTYP_CORE, PAKID_CORE_DEVICE_IOREQUEST.
        if word(0) != Some(0x4952_4472) {
            return;
        }
        let (Some(device_id), Some(file_id), Some(completion_id), Some(major)) =
            (word(4), word(8), word(12), word(16))
        else {
            return;
        };
        if self.name(device_id).is_none() {
            return;
        }
        let Ok(major_function) = MajorFunction::try_from(major) else {
            return; // the library answers these itself
        };
        let io = DeviceIoRequest {
            device_id,
            file_id,
            completion_id,
            major_function,
            minor_function: MinorFunction::from(word(20).unwrap_or(0)),
        };
        held(&self.refusals).push(self.reject(io));
        self.ready.notify_one();
    }

    /// A write too large to take: without it the document would be cut, so the job goes.
    pub fn reject(&self, io: DeviceIoRequest) -> SvcMessage {
        held(&self.jobs).remove(&(io.device_id, io.file_id));
        SvcMessage::from(refused(io, NtStatus::INSUFFICIENT_RESOURCES))
    }

    pub fn handle(&self, request: PrinterIoRequest) -> SvcMessage {
        let locked = self.locked.load(Ordering::Acquire);
        if locked {
            self.drop_jobs();
        }
        SvcMessage::from(match request {
            PrinterIoRequest::Create(r) => self.create(r.device_io_request, locked),
            PrinterIoRequest::Write(r) => self.write(r.device_io_request, &r.write_data),
            PrinterIoRequest::Close(r) => self.close(r.device_io_request),
        })
    }

    fn create(&self, io: DeviceIoRequest, locked: bool) -> RdpdrPdu {
        let Some(printer) = self.name(io.device_id) else {
            return refused(io, NtStatus::UNSUCCESSFUL);
        };
        if locked {
            return refused(io, NtStatus::ACCESS_DENIED);
        }
        let budget = &self.budget;
        if budget.open.load(Ordering::Acquire) >= MAX_OPEN
            || budget.jobs.load(Ordering::Acquire) >= MAX_JOBS
        {
            let _ = self.failed.send(printer.clone());
            return refused(io, NtStatus::INSUFFICIENT_RESOURCES);
        }
        budget.open.fetch_add(1, Ordering::AcqRel);
        budget.jobs.fetch_add(1, Ordering::AcqRel);
        let file_id = self.next.fetch_add(1, Ordering::Relaxed);
        let job = Job {
            printer: printer.clone(),
            data: Vec::new(),
            budget: budget.clone(),
            failed: self.failed.clone(),
            printed: false,
        };
        held(&self.jobs).insert((io.device_id, file_id), job);
        RdpdrPdu::DeviceCreateResponse(DeviceCreateResponse {
            device_io_reply: DeviceIoResponse::new(io, NtStatus::SUCCESS),
            file_id,
            information: Information::FILE_OPENED,
        })
    }

    fn write(&self, io: DeviceIoRequest, data: &[u8]) -> RdpdrPdu {
        let key = (io.device_id, io.file_id);
        let mut jobs = held(&self.jobs);
        let Some(job) = jobs.get_mut(&key) else {
            return refused(io, NtStatus::UNSUCCESSFUL);
        };
        let held = self.budget.bytes.load(Ordering::Acquire);
        let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
        if data.len() > MAX_BYTES.saturating_sub(held) || job.data.try_reserve(data.len()).is_err()
        {
            jobs.remove(&key);
            return refused(io, NtStatus::DISK_FULL);
        }
        self.budget.bytes.fetch_add(data.len(), Ordering::AcqRel);
        job.data.extend_from_slice(data);
        RdpdrPdu::DeviceWriteResponse(DeviceWriteResponse {
            device_io_reply: DeviceIoResponse::new(io, NtStatus::SUCCESS),
            length,
        })
    }

    fn close(&self, io: DeviceIoRequest) -> RdpdrPdu {
        let Some(job) = held(&self.jobs).remove(&(io.device_id, io.file_id)) else {
            return refused(io, NtStatus::UNSUCCESSFUL);
        };
        // Only a PDF goes to `lp`: it would print anything else as it pleases.
        if !job.data.starts_with(b"%PDF-") {
            return refused(io, NtStatus::UNSUCCESSFUL);
        }
        let lp = self.lp.clone();
        // A job whose thread does not start is dropped with the closure, and so reported.
        let _ = std::thread::Builder::new()
            .name("print".into())
            .spawn(move || {
                // The whole job moves here, not only the flag: it holds its place until then.
                let mut job = job;
                job.printed = print(&lp, &job.printer, &job.data);
            });
        RdpdrPdu::DeviceCloseResponse(DeviceCloseResponse {
            device_io_response: DeviceIoResponse::new(io, NtStatus::SUCCESS),
        })
    }
}

/// Whether `lp` took the whole document. Its output must not reach ours: that is the pipe to
/// the app.
fn print(lp: &[String], queue: &str, data: &[u8]) -> bool {
    let mut command = Command::new(&lp[0]);
    command
        .args(&lp[1..])
        .args(["-d", queue, "-t", "Mugs", "-o"])
        .arg("document-format=application/pdf")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // An AppImage's own libraries are not for the system's programs.
    if std::env::var_os("APPIMAGE").is_some() {
        command.env_remove("LD_LIBRARY_PATH");
    }
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let stdin = child.stdin.take();
    std::thread::scope(|scope| {
        let fed = scope.spawn(move || stdin.is_some_and(|mut s| s.write_all(data).is_ok()));
        let end = Instant::now() + LP_TIME;
        let done = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        fed.join().unwrap_or(false) && done
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_rdpdr::pdu::efs::{
        CreateDisposition, CreateOptions, DesiredAccess, DeviceCloseRequest, DeviceCreateRequest,
        DeviceWriteRequest, FileAttributes, SharedAccess,
    };
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    const DEVICE: u32 = 4;

    fn printers(lp: Vec<String>) -> (Arc<Printers>, UnboundedReceiver<String>) {
        let (failed, fails) = unbounded_channel();
        let printers = Printers::new(
            &["office".into()],
            DEVICE,
            lp,
            Arc::default(),
            Arc::default(),
            Budget::default(),
            failed,
        );
        (printers.unwrap(), fails)
    }

    fn none() -> Vec<String> {
        vec!["/nonexistent/lp".into()]
    }

    fn io(file_id: u32, major_function: MajorFunction) -> DeviceIoRequest {
        DeviceIoRequest {
            device_id: DEVICE,
            file_id,
            completion_id: 7,
            major_function,
            minor_function: MinorFunction::from(0),
        }
    }

    /// The answer's status and, for a create, the file id.
    fn sent(message: SvcMessage) -> (u32, u32) {
        let bytes = message.encode_unframed_pdu().unwrap();
        let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        (word(12), if bytes.len() > 16 { word(16) } else { 0 })
    }

    fn create(p: &Printers) -> (u32, u32) {
        sent(p.handle(PrinterIoRequest::Create(DeviceCreateRequest {
            device_io_request: io(0, MajorFunction::Create),
            desired_access: DesiredAccess::empty(),
            allocation_size: 0,
            file_attributes: FileAttributes::empty(),
            shared_access: SharedAccess::empty(),
            create_disposition: CreateDisposition::FILE_OPEN,
            create_options: CreateOptions::empty(),
            path: String::new(),
        })))
    }

    fn write(p: &Printers, file: u32, data: &[u8]) -> u32 {
        sent(p.handle(PrinterIoRequest::Write(DeviceWriteRequest {
            device_io_request: io(file, MajorFunction::Write),
            offset: 0,
            write_data: data.to_vec(),
        })))
        .0
    }

    fn close(p: &Printers, file: u32) -> u32 {
        sent(p.handle(PrinterIoRequest::Close(DeviceCloseRequest {
            device_io_request: io(file, MajorFunction::Close),
        })))
        .0
    }

    fn wait(p: &Printers) {
        p.budget.wait(Duration::from_secs(20));
        assert_eq!(p.budget.open.load(Ordering::Acquire), 0);
        assert_eq!(p.budget.bytes.load(Ordering::Acquire), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_job_goes_to_lp_whole() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let script = format!("cat > '{0}'; echo \"$@\" >> '{0}'", out.display());
        let (p, mut fails) = printers(["/bin/sh", "-c", &script, "lp"].map(String::from).to_vec());
        let (status, file) = create(&p);
        assert_eq!(status, 0);
        assert_eq!(write(&p, file, b"%PDF-1.7\n"), 0);
        assert_eq!(write(&p, file, b"body\n"), 0);
        assert_eq!(close(&p, file), 0);
        wait(&p);
        assert!(fails.try_recv().is_err());
        assert_eq!(
            std::fs::read_to_string(out).unwrap(),
            "%PDF-1.7\nbody\n-d office -t Mugs -o document-format=application/pdf\n"
        );
    }

    #[test]
    fn what_is_not_a_pdf_and_a_failing_lp_are_reported() {
        let (p, mut fails) = printers(none());
        let (_, file) = create(&p);
        write(&p, file, b"PK\x03\x04");
        assert_ne!(close(&p, file), 0);
        assert_eq!(fails.try_recv().unwrap(), "office");
        let (_, file) = create(&p);
        write(&p, file, b"%PDF-1.7");
        assert_eq!(close(&p, file), 0);
        wait(&p);
        assert_eq!(fails.try_recv().unwrap(), "office");
    }

    #[test]
    fn limits_hold_and_drop_the_whole_job() {
        let (p, mut fails) = printers(none());
        let files: Vec<u32> = (0..MAX_OPEN).map(|_| create(&p).1).collect();
        assert_ne!(create(&p).0, 0);
        assert_eq!(fails.try_recv().unwrap(), "office");
        p.budget.bytes.store(MAX_BYTES - 4, Ordering::Release);
        assert_ne!(write(&p, files[0], b"%PDF-1.7"), 0);
        assert_eq!(fails.try_recv().unwrap(), "office");
        assert_ne!(close(&p, files[0]), 0);
        p.budget.bytes.store(0, Ordering::Release);
        p.drop_jobs();
        wait(&p);
        p.budget.jobs.store(MAX_JOBS, Ordering::Release);
        assert_ne!(create(&p).0, 0);
    }

    #[test]
    fn a_refused_write_and_a_lock_leave_nothing_to_close() {
        let (p, mut fails) = printers(none());
        let (_, file) = create(&p);
        write(&p, file, b"%PDF-1.7");
        // The beginning of a write request too large to take.
        let mut message = 0x4952_4472u32.to_le_bytes().to_vec();
        for word in [DEVICE, file, 7, u32::from(MajorFunction::Write), 0] {
            message.extend_from_slice(&word.to_le_bytes());
        }
        crate::devices::SafeRdpdr::new(None, None, Some(Arc::clone(&p)))
            .refuser()
            .unwrap()
            .refuse(&message);
        assert_eq!(p.take().len(), 1);
        assert_eq!(fails.try_recv().unwrap(), "office");
        assert_ne!(close(&p, file), 0);
        assert!(fails.try_recv().is_err());

        let (_, file) = create(&p);
        write(&p, file, b"%PDF-1.7");
        p.locked.store(true, Ordering::Release);
        assert_ne!(write(&p, file, b"more"), 0);
        assert_eq!(fails.try_recv().unwrap(), "office");
        assert_ne!(create(&p).0, 0);
        assert_ne!(close(&p, file), 0);
        wait(&p);
    }
}
