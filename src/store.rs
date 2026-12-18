//! Ticket files, sidecars and the two locks under `<git-common-dir>/wheelsdown/`.
//!
//! Ticket files are the single authority. Every write is atomic (temp file, fsync, rename,
//! directory fsync) and happens under `queue.lock`. `run.lock` is held by the one worker that
//! processes tickets; observers never take it.

use crate::ticket::{
    HOLD_TICKET_VERSION, PUSH_BRANCH_TICKET_VERSION, State, TICKET_VERSION, Ticket,
};
use anyhow::{Context, Result, bail};
use rustix::io::{FdFlags, fcntl_setfd};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The worker's open `run.lock`, while it holds the lock.
static RUN_LOCK: Mutex<Option<File>> = Mutex::new(None);

/// A stored passing check result, re-validated on use.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Receipt {
    pub version: u32,
    pub digest: String,
    pub candidate: String,
    pub ticket: String,
    pub created_at: u64,
    /// The integration base the candidate was merged onto.
    #[serde(default)]
    pub base: Option<String>,
    /// The comparison base the checks saw as `WHEELSDOWN_BASE`.
    #[serde(default)]
    pub comparison: Option<String>,
    /// Digest of the key without the bases: receipts of the same branch, note, config,
    /// environment and inputs share it. Only those can carry across `irrelevant_paths`.
    #[serde(default)]
    pub family: Option<String>,
}

/// Pointer to the currently holding ticket so polling observers do not reparse every
/// historical ticket file. The ticket file itself remains the single authority.
#[derive(serde::Serialize, serde::Deserialize)]
struct HoldPointer {
    id: String,
}

pub struct Store {
    root: PathBuf,
}

impl Store {
    /// Opens the state directory, creating it private to the user (tickets, receipts and check
    /// logs may describe the repository and its checks' output).
    pub fn open(root: PathBuf) -> Result<Store> {
        for directory in [root.clone(), root.join("tickets"), root.join("logs")] {
            private_dir(&directory)?;
        }
        Ok(Store { root })
    }

    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn run_lock_path(&self) -> PathBuf {
        self.root.join("run.lock")
    }

    /// Runs `operation` while holding the short-lived queue lock.
    pub fn with_queue_lock<T>(&self, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        let file = lock_file(&self.root.join("queue.lock"))?;
        file.lock().context("cannot lock the queue")?;
        let result = operation();
        drop(file);
        result
    }

    /// Takes the run lock without waiting; `false` when another process holds it. The
    /// descriptor is inheritable so children keep the lock alive if the worker dies.
    pub fn try_run_lock(&self) -> Result<bool> {
        let file = lock_file(&self.run_lock_path())?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(error)) => return Err(error).context("cannot lock run.lock"),
        }
        fcntl_setfd(&file, FdFlags::empty()).context("cannot make run.lock inheritable")?;
        *RUN_LOCK.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(file);
        Ok(true)
    }

    pub fn receipt(&self, digest: &str) -> Option<Receipt> {
        let bytes = fs::read(self.root.join("receipts").join(format!("{digest}.json"))).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Every readable receipt (unreadable files are left alone).
    pub fn receipts(&self) -> Result<Vec<Receipt>> {
        let directory = self.root.join("receipts");
        let Ok(entries) = fs::read_dir(&directory) else {
            return Ok(Vec::new());
        };
        let mut receipts = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if let Ok(receipt) = serde_json::from_slice(&fs::read(&path)?) {
                receipts.push(receipt);
            }
        }
        Ok(receipts)
    }

    pub fn remove_receipt(&self, digest: &str) -> Result<()> {
        let path = self.root.join("receipts").join(format!("{digest}.json"));
        fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))
    }

    pub fn write_receipt(&self, receipt: &Receipt) -> Result<()> {
        let directory = self.root.join("receipts");
        private_dir(&directory)?;
        let path = directory.join(format!("{}.json", receipt.digest));
        write_atomic(&path, &serde_json::to_vec_pretty(receipt)?, 0o600)
    }

    /// Process ids with `run.lock` open (the worker and any child or orphan holding it).
    pub fn lock_holders(&self) -> Vec<u32> {
        let target = self.run_lock_path();
        let mut holders = Vec::new();
        let Ok(processes) = fs::read_dir("/proc") else {
            return holders;
        };
        for process in processes.flatten() {
            let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(descriptors) = fs::read_dir(process.path().join("fd")) else {
                continue;
            };
            let holds = descriptors
                .flatten()
                .any(|fd| fs::read_link(fd.path()).is_ok_and(|link| link == target));
            if holds {
                holders.push(pid);
            }
        }
        holders
    }

    /// All tickets in admission order.
    pub fn list(&self) -> Result<Vec<Ticket>> {
        let mut tickets = Vec::new();
        for entry in fs::read_dir(self.root.join("tickets"))? {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            tickets.push(read_ticket(&path)?);
        }
        tickets.sort_by_key(|ticket| ticket.seq);
        Ok(tickets)
    }

    pub fn find(&self, id: &str) -> Result<Ticket> {
        let suffix = format!("-{id}.json");
        for entry in fs::read_dir(self.root.join("tickets"))? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.ends_with(&suffix) {
                return read_ticket(&path);
            }
        }
        bail!("no ticket with id {id}")
    }

    /// Atomically replaces the ticket file. Call under the queue lock.
    pub fn save(&self, ticket: &Ticket) -> Result<()> {
        let path = self.root.join("tickets").join(ticket.file_name());
        let bytes = serde_json::to_vec_pretty(ticket)?;
        write_atomic(&path, &bytes, 0o600)
    }

    fn sidecar_path(&self, id: &str) -> PathBuf {
        self.root.join("tickets").join(format!("{id}.env"))
    }

    pub fn write_sidecar(&self, id: &str, values: &BTreeMap<String, String>) -> Result<()> {
        write_atomic(&self.sidecar_path(id), &serde_json::to_vec(values)?, 0o600)
    }

    /// The frozen secret environment, or `None` when the sidecar is gone.
    pub fn read_sidecar(&self, id: &str) -> Result<Option<BTreeMap<String, String>>> {
        match fs::read(self.sidecar_path(id)) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn remove_sidecar(&self, id: &str) {
        let _ = fs::remove_file(self.sidecar_path(id));
    }

    /// Removes sidecars left by a worker that stopped between a ticket's terminal record and
    /// the sidecar's removal.
    pub fn remove_finished_sidecars(&self) -> Result<()> {
        for ticket in self.list()? {
            if ticket.is_terminal() {
                self.remove_sidecar(&ticket.id);
            }
        }
        Ok(())
    }

    /// A per-ticket log directory, private to the user.
    pub fn ticket_logs(&self, id: &str) -> Result<PathBuf> {
        let directory = self.logs().join(id);
        private_dir(&directory)?;
        Ok(directory)
    }

    fn hold_pointer_path(&self) -> PathBuf {
        self.root.join("hold.json")
    }

    /// Records the active holding ticket id. Call under the queue lock.
    pub fn write_hold_pointer(&self, id: &str) -> Result<()> {
        let pointer = HoldPointer { id: id.to_string() };
        write_atomic(
            &self.hold_pointer_path(),
            &serde_json::to_vec(&pointer)?,
            0o600,
        )
    }

    /// Removes the hold pointer (all, or only when it still names `expected_id`). Call under
    /// the queue lock.
    pub fn clear_hold_pointer(&self, expected_id: Option<&str>) {
        let path = self.hold_pointer_path();
        if let Some(expected) = expected_id {
            let matches = fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<HoldPointer>(&bytes).ok())
                .is_some_and(|pointer| pointer.id == expected);
            if !matches {
                return;
            }
        }
        let _ = fs::remove_file(path);
    }

    /// Returns the currently holding ticket verified against its ticket file, without scanning
    /// the full ticket history.
    pub fn active_hold(&self) -> Result<Option<Ticket>> {
        let bytes = match fs::read(self.hold_pointer_path()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let Ok(pointer) = serde_json::from_slice::<HoldPointer>(&bytes) else {
            return Ok(None);
        };
        let Ok(ticket) = self.find(&pointer.id) else {
            return Ok(None);
        };
        if ticket.state == State::Holding && ticket.hold_decision.is_none() {
            Ok(Some(ticket))
        } else {
            Ok(None)
        }
    }
}

/// Closes the run lock (never an explicit unlock): an orphaned child keeps it alive.
pub fn release_run_lock() {
    RUN_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take();
}

/// Runs `operation` with the run-lock descriptor marked close-on-exec, so the processes it
/// starts do not inherit the lock. Used for network Git: credential caches and ssh
/// ControlPersist masters outlive the command and would otherwise block the queue. That is
/// safe because every push retry and recovery reads the remote back first. Checks and local
/// effectful Git keep inheriting the lock; a check that starts a daemon escaping its process
/// group (setsid) keeps the queue blocked until the daemon exits, and `status` shows its PID.
pub fn without_run_lock_inheritance<T>(operation: impl FnOnce() -> T) -> T {
    let guard = RUN_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(file) = guard.as_ref() {
        let _ = fcntl_setfd(file, FdFlags::CLOEXEC);
    }
    let result = operation();
    if let Some(file) = guard.as_ref() {
        let _ = fcntl_setfd(file, FdFlags::empty());
    }
    result
}

/// Creates `directory` (and parents) and makes it `0700`.
fn private_dir(directory: &Path) -> Result<()> {
    fs::create_dir_all(directory)
        .with_context(|| format!("cannot create {}", directory.display()))?;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("cannot make {} private", directory.display()))
}

/// Opens (creating) a log file for appending, private to the user.
pub fn private_log(path: &Path, truncate: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).mode(0o600);
    if truncate {
        options.write(true).truncate(true);
    } else {
        options.append(true);
    }
    let file = options
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

fn lock_file(path: &Path) -> Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))
}

fn read_ticket(path: &Path) -> Result<Ticket> {
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let ticket: Ticket = serde_json::from_slice(&bytes)
        .with_context(|| format!("cannot parse {}", path.display()))?;
    if !matches!(
        ticket.version,
        TICKET_VERSION | HOLD_TICKET_VERSION | PUSH_BRANCH_TICKET_VERSION
    ) {
        bail!(
            "{} has ticket version {}; this wheelsdown reads versions {TICKET_VERSION}..={PUSH_BRANCH_TICKET_VERSION}",
            path.display(),
            ticket.version
        );
    }
    Ok(ticket)
}

fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let directory = path.parent().context("path has no parent")?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temporary = directory.join(format!(".{name}.tmp"));
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(mode)
        .open(&temporary)
        .with_context(|| format!("cannot write {}", temporary.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path).with_context(|| format!("cannot replace {}", path.display()))?;
    File::open(directory)?.sync_all()?;
    Ok(())
}
