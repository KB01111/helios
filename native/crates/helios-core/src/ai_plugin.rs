//! Supervision and framed stdio bridge for the built-in `helios.ai` native worker (`helios-ai.exe`).
//!
//! - Zero idle footprint: the worker process is never spawned while `helios.ai` is disabled or in Safe Mode.
//! - Windows Job Object supervision (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`): terminating `helios-core` or
//!   disabling `helios.ai` immediately terminates `helios-ai.exe` and all child MCP subprocesses it spawned.
//! - Non-blocking async multiplexing: requests are forwarded over length-prefixed JSON on stdin/stdout without
//!   blocking other `helios-core` requests, and streaming [`helios_ipc::ai::AiEvent`]s are published directly
//!   to the core event bus under [`AI_EVENT_TOPIC`].

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
#[cfg(test)]
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use helios_ipc::ai::{
    AI_EVENT_TOPIC, AiEvent, AiRequest, AiWorkerMessage, AiWorkerRequest, RunStatus, read_worker_message,
    write_worker_request,
};
use helios_ipc::{ErrorBody, ErrorCode, Event, Frame, Outcome, ProtocolError};
use tokio::fs::File;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc, oneshot};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};

/// Optional environment variable overriding the path to `helios-ai.exe` (primarily for tests/dev).
pub const AI_BIN_ENV: &str = "HELIOS_AI_BIN";
const AI_BIN_NAME: &str = "helios-ai.exe";
const WORKER_QUEUE_CAPACITY: usize = 64;

/// A Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
///
/// Any process assigned to this job—and every child process it spawns (such as stdio MCP servers)—is
/// guaranteed to be terminated when this wrapper is dropped or when `helios-core` exits.
pub struct JobObject {
    handle: HANDLE,
}

// SAFETY: Windows Job Object handles are kernel handles safe to send and share across threads.
unsafe impl Send for JobObject {}
unsafe impl Sync for JobObject {}

impl JobObject {
    /// Creates an unnamed Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    pub fn new_kill_on_close() -> io::Result<Self> {
        // SAFETY: Null security attributes and unnamed job object are valid Win32 arguments.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self { handle };
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job.handle` is valid and `info` matches `JobObjectExtendedLimitInformation`.
        let ok = unsafe {
            SetInformationJobObject(
                job.handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Assigns a Win32 process handle to this Job Object.
    ///
    /// # Safety
    /// `process_handle` must be a valid Win32 process handle with `PROCESS_SET_QUOTA` and `PROCESS_TERMINATE`
    /// rights (or null, which returns an `InvalidInput` error).
    pub unsafe fn assign_process(&self, process_handle: HANDLE) -> io::Result<()> {
        if process_handle.is_null() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "process handle is null"));
        }
        // SAFETY: Both `self.handle` and `process_handle` are valid kernel handles per the caller's contract.
        let ok = unsafe { AssignProcessToJobObject(self.handle, process_handle) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Immediately terminates all processes currently in this Job Object.
    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        // SAFETY: `self.handle` is a valid Job Object handle owned by `self`.
        let ok = unsafe { TerminateJobObject(self.handle, exit_code) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        let _ = self.terminate(1);
        // SAFETY: `self.handle` was created by `CreateJobObjectW` and is closed once here.
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// Resolves the path to `helios-ai.exe`: checks `HELIOS_AI_BIN` first, then beside `current_exe()`.
pub fn resolve_binary_path(explicit_override: Option<&PathBuf>) -> Option<PathBuf> {
    if let Some(path) = explicit_override {
        return Some(path.clone());
    }
    if let Ok(value) = std::env::var(AI_BIN_ENV) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let current = std::env::current_exe().ok()?;
    Some(current.parent()?.join(AI_BIN_NAME))
}

/// Only the worker ends of the three pipes are inherited. Install job membership
/// in the same CreateProcessW call, before any worker code can run.
fn spawn_worker(binary: &std::path::Path, job: &JobObject) -> io::Result<(File, File, File)> {
    use std::os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, OwnedHandle},
    };
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Threading::*;

    let (input, stdin) = io::pipe()?;
    let (stdout, output) = io::pipe()?;
    let (stderr, error) = io::pipe()?;
    let handles = [input.as_raw_handle(), output.as_raw_handle(), error.as_raw_handle()];
    let path: Vec<u16> = binary.as_os_str().encode_wide().chain([0]).collect();
    let mut command: Vec<u16> = "helios-ai.exe --worker\0".encode_utf16().collect();
    let mut size = 0;

    // SAFETY: The pipe handles and job remain live through creation. The aligned
    // attribute buffer and both attribute values outlive the initialized list.
    unsafe {
        for handle in handles {
            if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size);
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        if InitializeProcThreadAttributeList(list, 2, 0, &mut size) == 0 {
            return Err(io::Error::last_os_error());
        }
        struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);
        impl Drop for Attributes {
            fn drop(&mut self) {
                // SAFETY: Guard exists only for a successfully initialized list.
                unsafe {
                    DeleteProcThreadAttributeList(self.0);
                }
            }
        }
        let _attributes = Attributes(list);
        for (key, values) in [
            (PROC_THREAD_ATTRIBUTE_JOB_LIST, std::slice::from_ref(&job.handle)),
            (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles.as_slice()),
        ] {
            if UpdateProcThreadAttribute(
                list,
                0,
                key as usize,
                values.as_ptr().cast(),
                size_of_val(values),
                null_mut(),
                null(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: handles[0],
                hStdOutput: handles[1],
                hStdError: handles[2],
                ..Default::default()
            },
            lpAttributeList: list,
        };
        let mut process = PROCESS_INFORMATION::default();
        if CreateProcessW(
            path.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
            null(),
            null(),
            &startup.StartupInfo,
            &mut process,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    let as_file = |pipe: OwnedHandle| File::from_std(pipe.into());
    Ok((as_file(stdin.into()), as_file(stdout.into()), as_file(stderr.into())))
}

type PendingMap = Arc<StdMutex<HashMap<u64, oneshot::Sender<Outcome>>>>;
type StateCallback = Arc<dyn Fn(bool, Option<String>) + Send + Sync>;

// A fast run can even finish before the StartRun response is written.
#[derive(PartialEq)]
enum RunPhase {
    Started,
    Acknowledged,
    FinishedBeforeAck,
}

#[derive(Clone, Default)]
struct Subscribers(Arc<StdMutex<Vec<Subscriber>>>);

struct Subscriber {
    client: mpsc::WeakSender<Frame>,
    queue: mpsc::Sender<Frame>,
    disconnect: tokio::task::AbortHandle,
}

impl Subscribers {
    fn deliver(&self, event: &Event) {
        self.0.lock().unwrap().retain(|sub| {
            if sub.queue.try_send(Frame::Event(event.clone())).is_err() {
                sub.disconnect.abort();
                return false;
            }
            true
        });
    }
}

fn ai_frame(event: AiEvent) -> Event {
    Event { topic: AI_EVENT_TOPIC.into(), payload: serde_json::to_value(event).expect("serializable AI event") }
}

struct ActiveWorker {
    runs: HashMap<String, RunPhase>,
    generation: u64,
    tx: mpsc::Sender<AiWorkerRequest>,
    pending: PendingMap,
    _job: JobObject,
    writer_task: tokio::task::JoinHandle<()>,
    reader_task: tokio::task::JoinHandle<()>,
    stderr_task: tokio::task::JoinHandle<()>,
}

impl ActiveWorker {
    fn interrupt(&self, events: &broadcast::Sender<Event>, clients: &Subscribers, reason: Option<&str>) {
        for (id, phase) in &self.runs {
            if *phase == RunPhase::FinishedBeforeAck {
                continue;
            }
            let event = ai_frame(AiEvent::RunFinished {
                run_id: id.clone(),
                status: if reason.is_some() { RunStatus::Failed } else { RunStatus::Cancelled },
                final_text: String::new(),
                error: reason.map(str::to_owned),
            });
            let _ = events.send(event.clone());
            clients.deliver(&event);
        }
    }

    fn abort_aux_tasks(&self) {
        self.writer_task.abort();
        self.stderr_task.abort();
    }

    fn abort_all_tasks(&self) {
        self.reader_task.abort();
        self.abort_aux_tasks();
    }
}

/// Removes an unanswered request from `pending` if the caller's future is cancelled or times out.
struct PendingGuard {
    id: u64,
    pending: PendingMap,
    active: bool,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if self.active {
            let mut map = self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            map.remove(&self.id);
        }
    }
}

/// Supervises the lifecycle and stdio RPC bridge for `helios-ai.exe`.
pub struct AiSupervisor {
    clients: Subscribers,
    binary_override: Option<PathBuf>,
    events: broadcast::Sender<Event>,
    on_state_change: StateCallback,
    worker: Arc<AsyncMutex<Option<ActiveWorker>>>,
    running: Arc<AtomicBool>,
    next_request_id: AtomicU64,
    next_generation: AtomicU64,
}

impl AiSupervisor {
    pub fn new(
        events: broadcast::Sender<Event>,
        on_state_change: StateCallback,
        binary_override: Option<PathBuf>,
    ) -> Self {
        Self {
            clients: Subscribers::default(),
            binary_override,
            events,
            on_state_change,
            worker: Arc::new(AsyncMutex::new(None)),
            running: Arc::new(AtomicBool::new(false)),
            next_request_id: AtomicU64::new(1),
            next_generation: AtomicU64::new(1),
        }
    }

    pub(crate) fn subscribe(&self, client: &mpsc::Sender<Frame>, enabled: bool, disconnect: tokio::task::AbortHandle) {
        let mut clients = self.clients.0.lock().unwrap();
        clients.retain(|c| c.client.upgrade().is_some_and(|other| !other.same_channel(client)));
        if enabled {
            let (queue, mut rx) = mpsc::channel(64);
            let weak = client.downgrade();
            clients.push(Subscriber { client: weak.clone(), queue, disconnect });
            tokio::spawn(async move {
                while let Some(frame) = rx.recv().await {
                    let Some(client) = weak.upgrade() else { break };
                    if client.send(frame).await.is_err() {
                        break;
                    }
                }
            });
        }
    }

    pub fn binary_path(&self) -> Option<PathBuf> {
        resolve_binary_path(self.binary_override.as_ref())
    }

    pub fn binary_available(&self) -> bool {
        self.binary_path().is_some_and(|path| path.is_file())
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Lazily spawns `helios-ai.exe --worker` if it is not already running.
    pub async fn ensure_started(&self) -> Result<(), String> {
        self.acquire_worker().await.map(|_| ())
    }

    #[cfg(test)]
    pub(crate) async fn hold_worker_for_test(&self, locked: oneshot::Sender<()>, release: oneshot::Receiver<()>) {
        let _guard = self.worker.lock().await;
        let _ = locked.send(());
        let _ = release.await;
    }

    /// Stops `helios-ai.exe` and terminates its Job Object immediately.
    pub async fn stop(&self) {
        let mut guard = self.worker.lock().await;
        self.running.store(false, Ordering::SeqCst);
        if let Some(active) = guard.take() {
            active.interrupt(&self.events, &self.clients, None);
            fail_all_pending(&active.pending, ErrorCode::Disabled, "helios.ai was stopped");
            active.abort_all_tasks();
            drop(active);
            (self.on_state_change)(false, None);
        }
    }

    /// Forwards an [`AiRequest`] to `helios-ai.exe`, lazily spawning it if needed.
    pub async fn forward(&self, request: AiRequest) -> Outcome {
        self.prepare(request).await.await
    }

    /// Acquire under the server's enablement gate; release it before waiting for a reply.
    pub(crate) async fn prepare(&self, request: AiRequest) -> impl Future<Output = Outcome> + '_ {
        let worker = self.acquire_worker().await;
        async move {
            let (tx, pending) = match worker {
                Ok(pair) => pair,
                Err(message) => return Outcome::Error(ErrorBody { code: ErrorCode::PluginFailed, message }),
            };
            self.send_via(tx, pending, request).await
        }
    }

    /// Forwards an [`AiRequest`] only if the worker is already running; never spawns a new process.
    pub async fn forward_if_running(&self, request: AiRequest) -> Option<Outcome> {
        let handle = {
            let guard = self.worker.lock().await;
            guard.as_ref().filter(|w| !w.tx.is_closed()).map(|w| (w.tx.clone(), w.pending.clone()))
        };
        let (tx, pending) = handle?;
        Some(self.send_via(tx, pending, request).await)
    }

    async fn send_via(&self, tx: mpsc::Sender<AiWorkerRequest>, pending: PendingMap, request: AiRequest) -> Outcome {
        let id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut map = pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            map.insert(id, resp_tx);
        }
        let mut guard = PendingGuard { id, pending, active: true };
        if tx.send(AiWorkerRequest { id, request }).await.is_err() {
            return Outcome::Error(ErrorBody {
                code: ErrorCode::PluginFailed,
                message: "helios-ai worker channel closed".to_owned(),
            });
        }
        match resp_rx.await {
            Ok(outcome) => {
                guard.active = false;
                outcome
            }
            Err(_) => {
                guard.active = false;
                Outcome::Error(ErrorBody {
                    code: ErrorCode::PluginFailed,
                    message: "helios-ai worker exited while handling request".to_owned(),
                })
            }
        }
    }

    async fn acquire_worker(&self) -> Result<(mpsc::Sender<AiWorkerRequest>, PendingMap), String> {
        let pair = {
            let mut guard = self.worker.lock().await;
            if let Some(active) = guard.as_ref()
                && !active.tx.is_closed()
            {
                return Ok((active.tx.clone(), active.pending.clone()));
            }
            // Drop any dead worker and its Job Object before spawning a fresh one.
            if let Some(dead) = guard.take() {
                fail_all_pending(&dead.pending, ErrorCode::PluginFailed, "helios-ai worker restarted");
                dead.interrupt(&self.events, &self.clients, Some("helios-ai worker restarted"));
                dead.abort_all_tasks();
                drop(dead);
                self.running.store(false, Ordering::SeqCst);
                (self.on_state_change)(false, Some("helios-ai worker restarted".into()));
            }

            let binary = self.binary_path().ok_or_else(|| "cannot resolve path to helios-ai.exe".to_owned())?;
            if !binary.is_file() {
                return Err(format!("helios-ai binary not found at {}", binary.display()));
            }

            let job = JobObject::new_kill_on_close()
                .map_err(|error| format!("failed to create Job Object for helios-ai: {error}"))?;

            let (mut stdin, mut stdout, stderr) = spawn_worker(&binary, &job)
                .map_err(|error| format!("failed to spawn {} in job: {error}", binary.display()))?;

            let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
            let (tx, mut rx) = mpsc::channel::<AiWorkerRequest>(WORKER_QUEUE_CAPACITY);
            let pending: PendingMap = Arc::default();

            let writer_task = tokio::spawn(async move {
                while let Some(req) = rx.recv().await {
                    if let Err(error) = write_worker_request(&mut stdin, &req).await {
                        tracing::debug!(%error, "helios-ai stdin write failed");
                        break;
                    }
                }
            });

            let stderr_task = tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(target: "helios_ai", "{line}");
                }
            });

            let reader_pending = pending.clone();
            let clients = self.clients.clone();
            let reader_events = self.events.clone();
            let reader_worker = self.worker.clone();
            let reader_running = self.running.clone();
            let reader_callback = self.on_state_change.clone();

            let reader_task = tokio::spawn(async move {
                let mut exit_reason = "helios-ai worker exited unexpectedly".to_owned();
                loop {
                    match read_worker_message(&mut stdout).await {
                        Ok(None) => break,
                        Ok(Some(Ok(AiWorkerMessage::Response { id, outcome }))) => {
                            let mut guard = reader_worker.lock().await;
                            let Some(active) = guard.as_mut().filter(|w| w.generation == generation) else {
                                return;
                            };
                            if let Outcome::Ok(value) = &outcome
                                && let Some(id) = value.get("run_id").and_then(serde_json::Value::as_str)
                                && value.get("session_id").is_some()
                                && active.runs.remove(id) != Some(RunPhase::FinishedBeforeAck)
                            {
                                active.runs.insert(id.to_owned(), RunPhase::Acknowledged);
                            }
                            let sender = {
                                let mut map = reader_pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                map.remove(&id)
                            };
                            if let Some(sender) = sender {
                                let _ = sender.send(outcome);
                            }
                        }
                        Ok(Some(Ok(AiWorkerMessage::Event(event)))) => {
                            let mut guard = reader_worker.lock().await;
                            let Some(active) = guard.as_mut().filter(|w| w.generation == generation) else {
                                return;
                            };
                            match &event {
                                AiEvent::RunStarted { run_id, .. } => {
                                    active.runs.entry(run_id.clone()).or_insert(RunPhase::Started);
                                }
                                AiEvent::RunFinished { run_id, .. }
                                    if active.runs.remove(run_id) == Some(RunPhase::Started) =>
                                {
                                    active.runs.insert(run_id.clone(), RunPhase::FinishedBeforeAck);
                                }
                                _ => {}
                            }
                            let event = ai_frame(event);
                            clients.deliver(&event);
                            let _ = reader_events.send(event);
                        }
                        Ok(Some(Err(error @ (ProtocolError::FrameTooLarge(_) | ProtocolError::EmptyFrame)))) => {
                            exit_reason = format!("helios-ai framing error: {error}");
                            tracing::warn!("{exit_reason}");
                            break;
                        }
                        Ok(Some(Err(error))) => {
                            tracing::warn!("ignoring malformed message from helios-ai: {error}");
                        }
                        Err(error) => {
                            exit_reason = format!("helios-ai stdout read error: {error}");
                            tracing::debug!("{exit_reason}");
                            break;
                        }
                    }
                }

                let mut guard = reader_worker.lock().await;
                fail_all_pending(&reader_pending, ErrorCode::PluginFailed, &exit_reason);
                if guard.as_ref().is_some_and(|active| active.generation == generation) {
                    reader_running.store(false, Ordering::SeqCst);
                    let dead = guard.take().unwrap();
                    dead.interrupt(&reader_events, &clients, Some(&exit_reason));
                    // Abort auxiliary tasks and drop the Job Object so any grandchild MCP processes die.
                    dead.abort_aux_tasks();
                    drop(dead);
                    (reader_callback)(false, Some(exit_reason));
                }
            });

            let pair = (tx.clone(), pending.clone());
            *guard = Some(ActiveWorker {
                runs: HashMap::new(),
                generation,
                tx,
                pending,
                _job: job,
                writer_task,
                reader_task,
                stderr_task,
            });
            self.running.store(true, Ordering::SeqCst);
            tracing::info!(binary = %binary.display(), generation, "helios-ai worker started");
            (self.on_state_change)(true, None);
            pair
        };
        Ok(pair)
    }
}

fn fail_all_pending(pending: &PendingMap, code: ErrorCode, message: &str) {
    let entries: Vec<_> = {
        let mut map = pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        map.drain().collect()
    };
    for (_, sender) in entries {
        let _ = sender.send(Outcome::Error(ErrorBody { code, message: message.to_owned() }));
    }
}

#[cfg(test)]
pub(crate) use tests::build_mock_worker;

#[cfg(test)]
mod tests {
    use super::*;
    use helios_ipc::ai::{AiEvent, AiMode, AiStartRunResult, RunStatus};
    use std::time::{Duration, Instant};

    /// Compiles a tiny `std`-only mock `helios-ai.exe` into `dir` using `rustc`.
    pub(crate) fn build_mock_worker(dir: &std::path::Path) -> PathBuf {
        let src = dir.join("mock_ai.rs");
        let exe = dir.join("mock-helios-ai.exe");
        std::fs::write(
            &src,
            r#"
use std::io::{self, Read, Write};

fn read_frame<R: Read>(r: &mut R) -> io::Result<Option<String>> {
    let mut hdr = [0u8; 4];
    match r.read_exact(&mut hdr) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(hdr) as usize;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn write_frame<W: Write>(w: &mut W, json: &str) -> io::Result<()> {
    let bytes = json.as_bytes();
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(bytes)?;
    w.flush()
}

fn extract_u64(json: &str, key: &str) -> u64 {
    let pat = format!("\"{key}\":");
    let pos = json.find(&pat).unwrap() + pat.len();
    let rest = &json[pos..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().unwrap()
}

fn main() {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    while let Ok(Some(msg)) = read_frame(&mut stdin) {
        let id = extract_u64(&msg, "id");
        if msg.contains("\"crash\"") {
            std::process::exit(42);
        } else if msg.contains("\"get_status\"") {
            let resp = format!(
                "{{\"kind\":\"response\",\"id\":{id},\"ok\":{{\"enabled\":true,\"running\":true,\"safe_mode\":false,\"binary_available\":true,\"provider_model\":\"mock:model\",\"mcp_servers\":2}}}}"
            );
            write_frame(&mut stdout, &resp).unwrap();
        } else if msg.contains("\"start_run\"") {
            let ev1 = "{\"kind\":\"event\",\"event\":\"run_started\",\"run_id\":\"r1\",\"session_id\":\"s1\"}";
            let ev2 = "{\"kind\":\"event\",\"event\":\"token_delta\",\"run_id\":\"r1\",\"text\":\"hello\"}";
            let ev3 = "{\"kind\":\"event\",\"event\":\"run_finished\",\"run_id\":\"r1\",\"status\":\"completed\",\"final_text\":\"hello\"}";
            if msg.contains("\"hang\"") || msg.contains("\"exit_after_start\"") {
                let resp = format!(
                    "{{\"kind\":\"response\",\"id\":{id},\"ok\":{{\"run_id\":\"r2\",\"session_id\":\"s1\"}}}}"
                );
                write_frame(&mut stdout, &resp).unwrap();
                if msg.contains("\"exit_after_start\"") { return; }
                continue;
            }
            write_frame(&mut stdout, ev1).unwrap();
            write_frame(&mut stdout, ev2).unwrap();
            write_frame(&mut stdout, ev3).unwrap();
            let resp = format!(
                "{{\"kind\":\"response\",\"id\":{id},\"ok\":{{\"run_id\":\"r1\",\"session_id\":\"s1\"}}}}"
            );
            write_frame(&mut stdout, &resp).unwrap();
        } else {
            let resp = format!("{{\"kind\":\"response\",\"id\":{id},\"ok\":null}}");
            write_frame(&mut stdout, &resp).unwrap();
        }
    }
}
"#,
        )
        .unwrap();
        let status = std::process::Command::new("rustc")
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .status()
            .expect("rustc must be available in test environment");
        assert!(status.success(), "failed to compile mock worker");
        exe
    }

    #[test]
    fn job_object_kills_assigned_process_on_drop() {
        let job = JobObject::new_kill_on_close().unwrap();
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/C", "ping", "-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        use std::os::windows::io::AsRawHandle;
        // SAFETY: `child` is alive and owns the process handle returned by `as_raw_handle()`.
        unsafe { job.assign_process(child.as_raw_handle()) }.unwrap();
        assert!(child.try_wait().unwrap().is_none(), "child should still be running");

        let started = Instant::now();
        drop(job);
        let status = child.wait().unwrap();
        assert!(!status.success(), "terminated process should not report success");
        assert!(started.elapsed() < Duration::from_secs(5), "JobObject drop must terminate child promptly");
    }

    #[tokio::test]
    async fn full_subscriber_is_disconnected_without_blocking_healthy_subscribers() {
        let (events, _) = broadcast::channel(1);
        let supervisor = AiSupervisor::new(events, Arc::new(|_, _| {}), None);
        let (slow, _blocked) = mpsc::channel(1);
        let (fast, mut frames) = mpsc::channel(1);
        let stalled = tokio::spawn(std::future::pending::<()>());
        let healthy = tokio::spawn(std::future::pending::<()>());
        supervisor.subscribe(&slow, true, stalled.abort_handle());
        supervisor.subscribe(&fast, true, healthy.abort_handle());
        for i in 0..80 {
            let event = Event { topic: AI_EVENT_TOPIC.into(), payload: serde_json::json!(i) };
            supervisor.clients.deliver(&event);
            let received = tokio::time::timeout(Duration::from_secs(2), frames.recv()).await.unwrap();
            assert_eq!(received, Some(Frame::Event(event)));
        }
        assert!(stalled.is_finished());
        assert!(!healthy.is_finished());
        healthy.abort();
    }

    #[tokio::test]
    async fn supervisor_spawns_streams_events_recovers_from_crash_and_stops() {
        let temp = tempfile::tempdir().unwrap();
        let mock_bin = build_mock_worker(temp.path());
        let (events_tx, mut events_rx) = broadcast::channel(32);
        let transitions: Arc<StdMutex<Vec<bool>>> = Arc::default();
        let transitions_cb = transitions.clone();

        let supervisor = AiSupervisor::new(
            events_tx,
            Arc::new(move |running, _err| {
                transitions_cb.lock().unwrap().push(running);
            }),
            Some(mock_bin),
        );

        assert!(!supervisor.is_running(), "lazy spawn: must not run until first use");
        assert!(supervisor.binary_available());

        // Forward StartRun -> lazy spawn + streaming AiEvents + typed response.
        let outcome = supervisor
            .forward(AiRequest::StartRun { session_id: None, prompt: "hello".into(), mode: AiMode::Auto })
            .await;
        assert!(supervisor.is_running());
        match outcome {
            Outcome::Ok(val) => {
                let parsed: AiStartRunResult = serde_json::from_value(val).unwrap();
                assert_eq!(parsed.run_id, "r1");
                assert_eq!(parsed.session_id, "s1");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        // Verify all 3 streamed AiEvents arrived on AI_EVENT_TOPIC.
        let mut received = Vec::new();
        for _ in 0..3 {
            let ev = tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await.unwrap().unwrap();
            assert_eq!(ev.topic, AI_EVENT_TOPIC);
            received.push(serde_json::from_value::<AiEvent>(ev.payload).unwrap());
        }
        assert_eq!(
            received,
            vec![
                AiEvent::RunStarted { run_id: "r1".into(), session_id: "s1".into() },
                AiEvent::TokenDelta { run_id: "r1".into(), text: "hello".into() },
                AiEvent::RunFinished {
                    run_id: "r1".into(),
                    status: RunStatus::Completed,
                    final_text: "hello".into(),
                    error: None,
                },
            ]
        );

        // Trigger crash -> in-flight request fails cleanly with PluginFailed and worker cleans up.
        let crashed = supervisor
            .forward(AiRequest::StartRun { session_id: None, prompt: "crash".into(), mode: AiMode::Auto })
            .await;
        assert!(
            matches!(crashed, Outcome::Error(ref e) if e.code == ErrorCode::PluginFailed),
            "expected PluginFailed on crash, got {crashed:?}"
        );

        // Wait briefly for reader cleanup to mark running = false.
        for _ in 0..50 {
            if !supervisor.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!supervisor.is_running(), "crashed worker should be marked stopped");

        // Next request lazily respawns a healthy worker!
        let recovered = supervisor.forward(AiRequest::ListTools).await;
        assert!(matches!(recovered, Outcome::Ok(_)), "expected respawn to succeed, got {recovered:?}");
        assert!(supervisor.is_running());

        assert!(events_rx.try_recv().is_err(), "a late StartRun reply must not resurrect a finished run");
        let (outgoing, mut frames) = mpsc::channel(1);
        supervisor.subscribe(&outgoing, true, tokio::spawn(async {}).abort_handle());
        for (prompt, expected) in [("exit_after_start", RunStatus::Failed), ("hang", RunStatus::Cancelled)] {
            outgoing.send(Frame::Cancel { id: 9 }).await.unwrap();
            let start = supervisor
                .forward(AiRequest::StartRun { session_id: None, prompt: prompt.into(), mode: AiMode::Auto })
                .await;
            assert!(matches!(start, Outcome::Ok(_)));
            if expected == RunStatus::Cancelled {
                supervisor.stop().await;
            }
            let event = tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await.unwrap().unwrap();
            assert!(matches!(serde_json::from_value::<AiEvent>(event.payload.clone()).unwrap(),
                AiEvent::RunFinished {run_id, status, ..} if run_id == "r2" && status == expected));
            assert_eq!(frames.recv().await, Some(Frame::Cancel { id: 9 }));
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), frames.recv()).await.unwrap(),
                Some(Frame::Event(event))
            );
        }
        // Explicit stop is idempotent.
        supervisor.stop().await;
        assert!(!supervisor.is_running());
        assert!(transitions.lock().unwrap().len() >= 4);
    }
}
