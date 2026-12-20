//! Blocking jobs and bounded waits. UI operations dispatch to the main queue in their native adapters.
use std::time::Duration;

pub fn spawn_blocking(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("mac-panel".into()).spawn(f);
}

/// Runs `f` and waits for its answer, at most `limit`.
pub fn call<R: Send + 'static>(limit: Duration, f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let _ = std::thread::Builder::new().name("mac-call".into()).spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).ok()
}
