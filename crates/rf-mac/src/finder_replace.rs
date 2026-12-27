//! An opt-in, per-user SMAppService agent owns Finder clicks independently of Brysk's UI.
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::{NSBundle, NSError, NSString};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::UnixDatagram,
    },
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const PLIST: &str = "com.ifinder.app.finder-agent.plist";
static ENABLED: AtomicBool = AtomicBool::new(false);
static SUSPENDED: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicU8 = AtomicU8::new(0);
static CONTROL: OnceLock<mpsc::Sender<Command>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Status {
    Off,
    NeedsAccessibility,
    Active,
    TapUnavailable,
    AppUnavailable,
    NeedsBackgroundApproval,
    Starting,
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    pid: i32,
    status: Status,
    // Paths and modification dates can survive an app bundle replacement.
    image: (u64, u64),
}

fn file_id(path: &Path) -> Option<(u64, u64)> {
    let m = fs::metadata(path).ok()?;
    Some((m.dev(), m.ino()))
}

const REGISTERED: isize = 1;
const APPROVAL: isize = 2;
const HEALTH_INTERVAL: Duration = Duration::from_secs(15);

/// Only a live, matching helper completes startup. File notifications can speed
/// this up, but launchd can reject the executable before it writes any file.
#[derive(Default)]
struct Recovery {
    retry_at: Option<Instant>,
    attempts: u32,
}

impl Recovery {
    fn due(&mut self, now: Instant, registered: bool) -> bool {
        // Give a helper already being launched at login time to take the lock.
        if registered && self.retry_at.is_none() {
            self.retry_at = Some(now + Duration::from_millis(750));
        }
        self.retry_at.is_none_or(|when| now >= when)
    }

    fn attempted(&mut self, now: Instant) {
        let seconds = (2u64 << self.attempts.min(6)).min(120);
        self.attempts = self.attempts.saturating_add(1);
        self.retry_at = Some(now + Duration::from_secs(seconds));
    }

    fn next_check(&self, now: Instant) -> Duration {
        let poll = if self.attempts <= 2 {
            Duration::from_millis(250)
        } else {
            HEALTH_INTERVAL
        };
        self.retry_at.map_or(HEALTH_INTERVAL, |t| {
            t.saturating_duration_since(now).min(poll)
        })
    }
}
enum Command {
    Refresh,
    Permission,
    Suspend(mpsc::Sender<()>),
}

pub fn status() -> Status {
    match STATUS.load(Ordering::Relaxed) {
        1 => Status::NeedsAccessibility,
        2 => Status::Active,
        3 => Status::TapUnavailable,
        4 => Status::AppUnavailable,
        5 => Status::NeedsBackgroundApproval,
        6 => Status::Starting,
        _ => Status::Off,
    }
}
pub fn set_enabled(enabled: bool) {
    if ENABLED.swap(enabled, Ordering::AcqRel) != enabled {
        // Marker writes and IPC are serialized by the service worker.
        retry();
    }
}
pub fn retry() {
    if let Some(tx) = CONTROL.get() {
        let _ = tx.send(Command::Refresh);
    }
}
pub fn request_permission() {
    if let Some(tx) = CONTROL.get() {
        let _ = tx.send(Command::Permission);
    }
}

struct AgentPaths {
    bundle: PathBuf,
    helper: PathBuf,
    directory: PathBuf,
    marker: PathBuf,
}
impl AgentPaths {
    fn current() -> anyhow::Result<Self> {
        let executable = std::env::current_exe()?;
        let contents = executable
            .parent()
            .and_then(Path::parent)
            .filter(|p| p.file_name().is_some_and(|n| n == "Contents"))
            .ok_or_else(|| anyhow::anyhow!("Finder integration needs its app bundle"))?;
        let bundle = contents.parent().unwrap().to_path_buf();
        let info = NSBundle::bundleWithPath(&NSString::from_str(&bundle.to_string_lossy()))
            .ok_or_else(|| anyhow::anyhow!("Missing app bundle"))?;
        let identifier = info
            .bundleIdentifier()
            .ok_or_else(|| anyhow::anyhow!("Missing app identifier"))?
            .to_string();
        validate_agent_identity(
            &fs::read(contents.join("Library/LaunchAgents").join(PLIST))?,
            &identifier,
        )?;
        let directory = runtime_directory(&identifier);
        secure_directory(&directory)?;
        let hash = format!("{:x}", Sha256::digest(identifier.as_bytes()));
        let persistent = dirs::data_local_dir()
            .ok_or_else(|| anyhow::anyhow!("Missing application data directory"))?
            .join("iFinder/FinderAgents");
        fs::create_dir_all(&persistent)?;
        let persistent = persistent.join(&hash[..16]);
        secure_directory(&persistent)?;
        Ok(Self {
            helper: contents.join("MacOS/ifinder-finder-agent"),
            bundle,
            directory,
            marker: persistent.join("enabled"),
        })
    }
    fn snapshot(&self) -> Option<Snapshot> {
        use std::io::Read;
        let mut bytes = Vec::new();
        fs::File::open(self.directory.join("status.json"))
            .ok()?
            .take(1025)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 1024 {
            return None;
        }
        let state: Snapshot = serde_json::from_slice(&bytes).ok()?;
        (Some(state.image) == file_id(&self.helper)
            && crate::single_instance::process_is_stale(state.pid, &self.helper) == Some(false))
        .then_some(state)
    }
    fn send(&self, command: u8) -> bool {
        UnixDatagram::unbound()
            .and_then(|s| {
                s.set_nonblocking(true)?;
                s.send_to(&[command], self.directory.join("control.sock"))
            })
            .is_ok()
    }
    // A PID alone does not prove that the launch and click loops can still run.
    fn responsive(&self, pid: i32) -> bool {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let address = self.directory.join(format!(
            "probe-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let Ok(socket) = UnixDatagram::bind(&address) else {
            return false;
        };
        let mut reply = [0; 8];
        let result = socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .and_then(|_| socket.set_write_timeout(Some(Duration::from_millis(100))))
            .and_then(|_| socket.send_to(b"?", self.directory.join("control.sock")))
            .and_then(|_| socket.recv(&mut reply));
        let _ = fs::remove_file(address);
        matches!(result, Ok(4)) && reply[..4] == pid.to_le_bytes()
    }

    fn wait_for_exit(&self) -> anyhow::Result<()> {
        use std::os::fd::AsRawFd;
        let lock = match fs::File::open(self.directory.join("agent.lock")) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let until = Instant::now() + Duration::from_secs(1);
        loop {
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(());
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::WouldBlock || Instant::now() >= until {
                return Err(err.into());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn publish(&self, state: Status, image: (u64, u64)) {
        if let Ok(data) = serde_json::to_vec(&Snapshot {
            pid: std::process::id() as i32,
            status: state,
            image,
        }) {
            let temporary = self.directory.join("status.tmp");
            if fs::write(&temporary, data).is_ok() {
                let _ = fs::rename(temporary, self.directory.join("status.json"));
            }
        }
    }
}

fn validate_agent_identity(bytes: &[u8], identifier: &str) -> anyhow::Result<()> {
    use objc2_foundation::{
        NSArray, NSData, NSDictionary, NSPropertyListMutabilityOptions, NSPropertyListSerialization,
    };
    let plist = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &NSData::with_bytes(bytes),
            NSPropertyListMutabilityOptions(0),
            std::ptr::null_mut(),
        )
    }
    .map_err(|e| anyhow::anyhow!("Invalid Finder helper plist: {e}"))?;
    let dictionary = plist
        .downcast::<NSDictionary>()
        .map_err(|_| anyhow::anyhow!("Finder helper plist is not a dictionary"))?;
    let label = dictionary
        .objectForKey(&NSString::from_str("Label"))
        .and_then(|v| v.downcast::<NSString>().ok());
    let association = dictionary
        .objectForKey(&NSString::from_str("AssociatedBundleIdentifiers"))
        .and_then(|v| v.downcast::<NSArray>().ok())
        .filter(|ids| ids.count() == 1)
        .and_then(|ids| ids.objectAtIndex(0).downcast::<NSString>().ok());
    // A renamed screenshot/QA bundle must never unregister the installed app's LaunchAgent.
    anyhow::ensure!(
        label.is_some_and(|v| v.to_string() == format!("{identifier}.finder-agent"))
            && association.is_some_and(|v| v.to_string() == identifier),
        "Finder helper identifiers do not match this app bundle"
    );
    Ok(())
}

fn runtime_directory(identifier: &str) -> PathBuf {
    let hash = format!("{:x}", Sha256::digest(identifier.as_bytes()));
    PathBuf::from(format!(
        "/tmp/ifinder-finder-{}-{}",
        unsafe { libc::geteuid() },
        &hash[..16]
    ))
}
fn secure_directory(path: &Path) -> std::io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Unsafe Finder helper directory",
        ));
    }
    Ok(())
}

fn write_enabled(marker: &Path, enabled: bool) -> std::io::Result<()> {
    let temporary = marker.with_extension("tmp");
    fs::write(&temporary, if enabled { b"1" } else { b"0" })?;
    fs::rename(temporary, marker)
}

fn service_class() -> anyhow::Result<&'static AnyClass> {
    static CLASS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    (*CLASS.get_or_init(|| {
        // Loading Apple's framework explicitly also supports the small non-AppKit agent executable.
        let loaded = unsafe {
            !libc::dlopen(
                c"/System/Library/Frameworks/ServiceManagement.framework/ServiceManagement"
                    .as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            )
            .is_null()
        };
        if loaded {
            AnyClass::get(c"SMAppService")
        } else {
            None
        }
    }))
    .ok_or_else(|| anyhow::anyhow!("Service Management is unavailable"))
}
fn service() -> anyhow::Result<Retained<AnyObject>> {
    Ok(unsafe {
        msg_send![service_class()?, agentServiceWithPlistName: &*NSString::from_str(PLIST)]
    })
}
fn service_status(service: &AnyObject) -> isize {
    unsafe { msg_send![service, status] }
}
fn register(service: &AnyObject) -> anyhow::Result<()> {
    let mut error: *mut NSError = std::ptr::null_mut();
    let ok: Bool = unsafe { msg_send![service, registerAndReturnError: &mut error] };
    if ok.as_bool() || service_status(service) == 1 {
        return Ok(());
    }
    anyhow::bail!(
        "{}",
        unsafe { error.as_ref() }
            .map(|e| e.localizedDescription().to_string())
            .unwrap_or("Could not register Finder helper".into())
    )
}
fn unregister(service: &AnyObject) -> anyhow::Result<()> {
    if service_status(service) == 0 {
        return Ok(());
    }
    let (tx, rx) = mpsc::channel();
    let done = block2::RcBlock::new(move |error: *mut NSError| {
        let _ = tx.send(unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()));
    });
    unsafe {
        let _: () = msg_send![service, unregisterWithCompletionHandler: &*done];
    }
    if let Some(error) = rx.recv_timeout(Duration::from_secs(3))?
        && service_status(service) != 0
    {
        anyhow::bail!("{error}");
    }
    Ok(())
}
pub fn open_background_settings() {
    dispatch2::DispatchQueue::main().exec_async(|| {
        if let Ok(class) = service_class() {
            unsafe {
                let _: () = msg_send![class, openSystemSettingsLoginItems];
            }
        }
    });
}

/// All registration and status I/O stays off the UI thread. Filesystem events redraw the status row.
pub fn start(changed: impl Fn() + Send + 'static) {
    if cfg!(debug_assertions) {
        return;
    }
    CONTROL.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let watcher_tx = tx.clone();
        std::thread::Builder::new()
            .name("finder-service".into())
            .spawn(move || {
                let publish = |state: Status| {
                    if STATUS.swap(state as u8, Ordering::Relaxed) != state as u8 {
                        changed();
                    }
                };
                let paths = match AgentPaths::current() {
                    Ok(p) => p,
                    Err(e) => {
                        log::warn!("Finder service: {e:#}");
                        publish(Status::AppUnavailable);
                        return;
                    }
                };
                let main = paths.bundle.join("Contents/MacOS/ifinder");
                let Some(original) = file_id(&main) else {
                    publish(Status::AppUnavailable);
                    return;
                };
                use notify::Watcher;
                let watcher =
                    notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                        if event.is_ok_and(|e| {
                            e.paths
                                .iter()
                                .any(|p| p.file_name().is_some_and(|n| n == "status.json"))
                        }) {
                            let _ = watcher_tx.send(Command::Refresh);
                        }
                    });
                let _watcher = watcher.and_then(|mut w| {
                    w.watch(&paths.directory, notify::RecursiveMode::NonRecursive)?;
                    Ok(w)
                }).map_err(|e| log::warn!("Finder status watch unavailable, polling: {e}"));
                let mut permission = false;
                let mut recovery = Recovery::default();
                let mut next_check = None;
                let mut marker = None;
                loop {
                    let command = match next_check {
                        None => match rx.recv() { Ok(c) => c, Err(_) => break },
                        Some(delay) => match rx.recv_timeout(delay) {
                            Ok(c) => c,
                            Err(mpsc::RecvTimeoutError::Timeout) => Command::Refresh,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        },
                    };
                    // A previous installation must never unregister its successor.
                    if file_id(&main) != Some(original) {
                        publish(Status::AppUnavailable);
                        break;
                    }
                    objc2::rc::autoreleasepool(|_| {
                        if let Command::Suspend(done) = command {
                            SUSPENDED.store(true, Ordering::Release);
                            next_check = None;
                            if let Err(e) = service().and_then(|s| unregister(&s)) {
                                log::warn!("Finder helper shutdown: {e:#}");
                            }
                            let _ = done.send(());
                            return;
                        }
                        if SUSPENDED.load(Ordering::Acquire) { return; }
                        if matches!(command, Command::Permission) {
                            permission = true;
                            recovery = Recovery::default();
                        }
                        next_check = Some(HEALTH_INTERVAL);
                        let state = (|| -> anyhow::Result<Status> {
                            let enabled = ENABLED.load(Ordering::Acquire);
                            if marker != Some(enabled) {
                                write_enabled(&paths.marker, enabled)?;
                                marker = Some(enabled);
                                recovery = Recovery::default();
                            }
                            let svc = service()?;
                            if !enabled {
                                permission = false;
                                paths.send(b's');
                                unregister(&svc)?;
                                next_check = None;
                                return Ok(Status::Off);
                            }
                            anyhow::ensure!(paths.helper.is_file(), "Missing Finder helper");
                            let registration = service_status(&svc);
                            if registration == APPROVAL {
                                recovery = Recovery::default();
                                return Ok(Status::NeedsBackgroundApproval);
                            }
                            if registration == REGISTERED
                                && let Some(s) = paths.snapshot()
                                && paths.responsive(s.pid)
                            {
                                recovery = Recovery::default();
                                if permission && paths.send(b'p') {
                                    permission = false;
                                } else if s.status != Status::Active {
                                    paths.send(b'r');
                                }
                                return Ok(s.status);
                            }

                            if recovery.due(Instant::now(), registration == REGISTERED) {
                                recovery.attempted(Instant::now());
                                if registration == REGISTERED {
                                    log::warn!("Finder helper unavailable, renewing registration (attempt {})", recovery.attempts);
                                    unregister(&svc)?;
                                    paths.wait_for_exit()?;
                                }
                                if !ENABLED.load(Ordering::Acquire) || file_id(&main) != Some(original) {
                                    return Ok(Status::Off);
                                }
                                let fresh = service()?;
                                if service_status(&fresh) == APPROVAL {
                                    return Ok(Status::NeedsBackgroundApproval);
                                }
                                register(&fresh)?;
                                if service_status(&fresh) == APPROVAL {
                                    return Ok(Status::NeedsBackgroundApproval);
                                }
                            }
                            Ok(if recovery.attempts >= 3 { Status::TapUnavailable } else { Status::Starting })
                        })();
                        let state = state.unwrap_or_else(|e| {
                            log::warn!("Finder service: {e:#}");
                            Status::TapUnavailable
                        });
                        if recovery.retry_at.is_some() {
                            next_check = Some(recovery.next_check(Instant::now()));
                        }
                        publish(state);
                    });
                }
            })
            .expect("Finder service worker");
        let _ = tx.send(Command::Refresh);
        tx
    });
}

/// Call on the install worker before Sparkle replaces the executable. Settings retain the opt-in.
pub fn stop_for_update() {
    if let Some(tx) = CONTROL.get() {
        let (done, wait) = mpsc::channel();
        if tx.send(Command::Suspend(done)).is_ok() {
            let _ = wait.recv_timeout(Duration::from_secs(12));
        }
    }
}
pub fn resume_after_update_failure() {
    SUSPENDED.store(false, Ordering::Relaxed);
    retry();
}

pub fn run_agent() -> anyhow::Result<()> {
    let paths = std::sync::Arc::new(AgentPaths::current()?);
    use std::io::Read;
    let mut enabled = Vec::new();
    if fs::File::open(&paths.marker)
        .and_then(|f| f.take(2).read_to_end(&mut enabled))
        .is_err()
        || enabled != b"1"
    {
        return Ok(());
    }
    // Keep a flock for the lifetime of the agent; never unlink another running agent's socket.
    use std::os::fd::AsRawFd;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.directory.join("agent.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Ok(());
    }
    let image =
        file_id(&paths.helper).ok_or_else(|| anyhow::anyhow!("Missing Finder helper image"))?;
    let directory = paths.directory.clone();
    let socket = paths.directory.join("control.sock");
    let _ = fs::remove_file(&socket);
    let control = UnixDatagram::bind(socket)?;
    let launch_pending = std::sync::Arc::new(AtomicU64::new(0));
    let next_gen = std::sync::Arc::new(AtomicU64::new(1));
    let launch_flag = launch_pending.clone();
    let bundle = paths.bundle.clone();
    let (launch, requests) = mpsc::sync_channel::<u64>(1);
    std::thread::spawn(move || {
        while let Ok(generation) = requests.recv() {
            let bundle = bundle.clone();
            let launch_flag = launch_flag.clone();
            // Arm the deadline before dispatch. A stuck main queue cannot
            // otherwise start the watchdog or release subsequent clicks.
            let pending = launch_flag.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                if pending
                    .compare_exchange(generation, 0, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
                {
                    log::warn!("Finder redirect launch timed out; restoring Finder");
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg("/System/Library/CoreServices/Finder.app")
                        .status();
                }
            });
            dispatch2::DispatchQueue::main().exec_async(move || {
                if launch_flag.load(Ordering::Acquire) == generation {
                    open_ifinder(&bundle, launch_flag, generation);
                }
            });
        }
    });
    std::thread::spawn(move || {
        let mut command = [0u8; 8];
        while let Ok((size, sender)) = control.recv_from(&mut command) {
            if size == 1 {
                match command[0] {
                    b'?' => {
                        if let Some(address) = sender.as_pathname()
                            && address.parent() == Some(directory.as_path())
                            && address
                                .file_name()
                                .is_some_and(|n| n.as_encoded_bytes().starts_with(b"probe-"))
                        {
                            let address = address.to_owned();
                            dispatch2::DispatchQueue::main().exec_async(move || {
                                crate::finder_hook::when_responsive(move || {
                                    if let Ok(s) = UnixDatagram::unbound() {
                                        let _ = s.set_nonblocking(true);
                                        let _ =
                                            s.send_to(&std::process::id().to_le_bytes(), &address);
                                    }
                                });
                            });
                        }
                    }
                    b'p' => crate::finder_hook::request_permission(),
                    b'r' => crate::finder_hook::retry(),
                    b's' => std::process::exit(0),
                    _ => {}
                }
            }
        }
    });
    let target = paths.bundle.join("Contents/MacOS/ifinder");
    crate::finder_hook::set_enabled(true);
    crate::finder_hook::start(
        target,
        move || {
            let generation = next_gen.fetch_add(1, Ordering::Relaxed);
            if launch_pending
                .compare_exchange(0, generation, Ordering::AcqRel, Ordering::Relaxed)
                .is_err()
            {
                return true;
            }
            if launch.try_send(generation).is_ok() {
                true
            } else {
                let _ = launch_pending.compare_exchange(
                    generation,
                    0,
                    Ordering::Release,
                    Ordering::Relaxed,
                );
                false
            }
        },
        move |state| {
            let state = match state {
                crate::finder_hook::Status::Off => Status::Off,
                crate::finder_hook::Status::NeedsAccessibility => Status::NeedsAccessibility,
                crate::finder_hook::Status::Active => Status::Active,
                crate::finder_hook::Status::TapUnavailable => Status::TapUnavailable,
                crate::finder_hook::Status::AppUnavailable => Status::AppUnavailable,
            };
            paths.publish(state, image);
            if state == Status::AppUnavailable {
                std::process::exit(0);
            }
        },
    );
    use core_foundation::{
        base::TCFType,
        runloop::{
            CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext, CFRunLoopSourceCreate,
            kCFRunLoopCommonModes,
        },
    };
    extern "C" fn idle(_: *const std::ffi::c_void) {}
    let mut context = CFRunLoopSourceContext {
        version: 0,
        info: std::ptr::null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
        equal: None,
        hash: None,
        schedule: None,
        cancel: None,
        perform: idle,
    };
    let source = unsafe {
        CFRunLoopSource::wrap_under_create_rule(CFRunLoopSourceCreate(
            std::ptr::null(),
            0,
            &mut context,
        ))
    };
    unsafe {
        CFRunLoop::get_current().add_source(&source, kCFRunLoopCommonModes);
    }
    CFRunLoop::run_current();
    Ok(())
}

fn open_ifinder(bundle: &Path, pending: std::sync::Arc<AtomicU64>, generation: u64) {
    use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
    use objc2_foundation::NSURL;
    let bundle_fallback = bundle.to_path_buf();
    let config = NSWorkspaceOpenConfiguration::configuration();
    config.setActivates(true);
    config.setCreatesNewApplicationInstance(false);
    let pending_done = pending.clone();
    let done = block2::RcBlock::new(move |_: *mut NSRunningApplication, error: *mut NSError| {
        if pending_done
            .compare_exchange(generation, 0, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            return; // Timeout already handed this click back to Finder.
        }
        if let Some(error) = unsafe { error.as_ref() } {
            log::warn!("Finder redirect launch failed: {error}");
            match std::process::Command::new("/usr/bin/open")
                .arg(&bundle_fallback)
                .spawn()
            {
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        if !child.wait().is_ok_and(|s| s.success()) {
                            let _ = std::process::Command::new("/usr/bin/open")
                                .arg("/System/Library/CoreServices/Finder.app")
                                .status();
                        }
                    });
                }
                Err(_) => {
                    let _ =
                        crate::shell::open(Path::new("/System/Library/CoreServices/Finder.app"));
                }
            }
        }
    });
    let url = NSURL::fileURLWithPath(&NSString::from_str(&bundle.to_string_lossy()));
    NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
        &url,
        &config,
        Some(&done),
    );
}

#[cfg(test)]
mod tests {
    use super::{runtime_directory, secure_directory};
    #[test]
    fn registration_without_a_status_event_recovers_and_backs_off() {
        use super::{Duration, Instant, Recovery};
        let now = Instant::now();
        let mut r = Recovery::default();
        assert!(!r.due(now, true));
        assert!(!r.due(now + Duration::from_millis(749), true));
        let first = now + Duration::from_millis(750);
        assert!(r.due(first, true));
        r.attempted(first);
        for _ in 0..20 {
            assert!(!r.due(first, true));
        }
        assert!(r.due(first + Duration::from_secs(2), true));
        for _ in 0..100 {
            r.attempted(first);
        }
        assert!(!r.due(first + Duration::from_secs(119), true));
        assert!(r.due(first + Duration::from_secs(120), true));
        assert!(Recovery::default().due(now, false));
    }

    #[test]
    fn stale_helper_cannot_confirm_a_different_process() {
        use std::os::unix::net::UnixDatagram;
        let directory = runtime_directory(&format!("probe-test-{}", std::process::id()));
        secure_directory(&directory).unwrap();
        let paths = super::AgentPaths {
            bundle: directory.clone(),
            helper: std::env::current_exe().unwrap(),
            marker: directory.join("enabled"),
            directory: directory.clone(),
        };
        let control = UnixDatagram::bind(directory.join("control.sock")).unwrap();
        control
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let t = std::thread::spawn(move || {
            for _ in 0..2 {
                let mut b = [0; 1];
                let (_, peer) = control.recv_from(&mut b).unwrap();
                assert_eq!(b, *b"?");
                control
                    .send_to(&42i32.to_le_bytes(), peer.as_pathname().unwrap())
                    .unwrap();
            }
        });
        assert!(!paths.responsive(99));
        assert!(paths.responsive(42));
        t.join().unwrap();
        assert!(!paths.responsive(42));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn wedged_control_endpoint_has_a_deadline_and_leaves_no_reply_socket() {
        let directory = runtime_directory(&format!("wedged-test-{}", std::process::id()));
        secure_directory(&directory).unwrap();
        let paths = super::AgentPaths {
            bundle: directory.clone(),
            helper: std::env::current_exe().unwrap(),
            marker: directory.join("enabled"),
            directory: directory.clone(),
        };
        let _busy = std::os::unix::net::UnixDatagram::bind(directory.join("control.sock")).unwrap();
        let started = std::time::Instant::now();
        assert!(!paths.responsive(42));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn successor_waits_for_previous_helper_lock() {
        use std::os::fd::AsRawFd;
        let directory = runtime_directory(&format!("lock-test-{}", std::process::id()));
        secure_directory(&directory).unwrap();
        let paths = super::AgentPaths {
            bundle: directory.clone(),
            helper: std::env::current_exe().unwrap(),
            marker: directory.join("enabled"),
            directory: directory.clone(),
        };
        let lock = std::fs::File::create(directory.join("agent.lock")).unwrap();
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
        let thread = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(75));
            drop(lock);
        });
        paths.wait_for_exit().unwrap();
        thread.join().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_app_never_initializes_the_finder_service() {
        super::start(|| panic!("debug must not register a Finder service"));
        assert!(super::CONTROL.get().is_none());
    }

    #[test]
    fn copied_app_cannot_control_another_bundles_finder_service() {
        let production =
            include_bytes!("../../../packaging/macos/com.ifinder.app.finder-agent.plist");
        super::validate_agent_identity(production, "com.ifinder.app").unwrap();
        assert!(super::validate_agent_identity(production, "com.ifinder.app.diskshot").is_err());
        let qa = std::str::from_utf8(production)
            .unwrap()
            .replace("com.ifinder.app", "com.ifinder.app.qa");
        super::validate_agent_identity(qa.as_bytes(), "com.ifinder.app.qa").unwrap();
        assert!(super::validate_agent_identity(qa.as_bytes(), "com.ifinder.app").is_err());
        let wrong_parent = qa.replace(
            "<string>com.ifinder.app.qa</string>",
            "<string>com.ifinder.app</string>",
        );
        assert!(
            super::validate_agent_identity(wrong_parent.as_bytes(), "com.ifinder.app.qa").is_err()
        );
        for invalid in [
            b"not a plist".as_slice(),
            b"<plist><array/></plist>",
            b"<plist><dict/></plist>",
        ] {
            assert!(super::validate_agent_identity(invalid, "com.ifinder.app").is_err());
        }
    }

    #[test]
    fn status_rejects_unbounded_payloads_and_unrelated_processes() {
        let directory = runtime_directory(&format!("status-test-{}", std::process::id()));
        secure_directory(&directory).unwrap();
        let paths = super::AgentPaths {
            bundle: directory.clone(),
            helper: std::env::current_exe().unwrap(),
            marker: directory.join("enabled"),
            directory: directory.clone(),
        };
        std::fs::write(
            directory.join("status.json"),
            serde_json::to_vec(&super::Snapshot {
                pid: std::process::id() as i32,
                status: super::Status::Active,
                image: super::file_id(&paths.helper).unwrap(),
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(paths.snapshot().unwrap().status, super::Status::Active);
        paths.publish(super::Status::Active, (0, 0));
        assert!(paths.snapshot().is_none(), "old helper at the same path");
        std::fs::write(
            directory.join("status.json"),
            b"{\"pid\":-1,\"status\":\"Active\"}",
        )
        .unwrap();
        assert!(paths.snapshot().is_none());
        std::fs::write(directory.join("status.json"), vec![b' '; 1025]).unwrap();
        assert!(paths.snapshot().is_none());
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn control_paths_are_short_and_separate_qa_from_the_installed_app() {
        let main = runtime_directory("com.rexmont.brysk");
        assert_ne!(main, runtime_directory("com.rexmont.brysk.qa"));
        assert_eq!(main, runtime_directory("com.rexmont.brysk"));
        assert!(main.join("control.sock").as_os_str().len() < 104);
    }
    #[test]
    fn helper_directory_rejects_symlinks_and_shared_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let base =
            std::env::temp_dir().join(format!("brysk-agent-directory-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir(&base).unwrap();
        let safe = base.join("safe");
        secure_directory(&safe).unwrap();
        let alias = base.join("alias");
        symlink(&safe, &alias).unwrap();
        assert!(secure_directory(&alias).is_err());
        std::fs::set_permissions(&safe, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(secure_directory(&safe).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
}
