//! Platform-specific shutdown signal handling.

/// Signal handlers registered synchronously (before the ready line), so a
/// signal cannot slip in between advertising readiness and installing them.
#[cfg(unix)]
pub(super) struct ShutdownSignals {
    term: tokio::signal::unix::Signal,
    int: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl ShutdownSignals {
    pub(super) fn install() -> std::io::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            int: signal(SignalKind::interrupt())?,
        })
    }

    pub(super) async fn recv(mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.int.recv() => {}
        }
    }
}

#[cfg(windows)]
pub(super) struct ShutdownSignals {
    ctrl_c: tokio::signal::windows::CtrlC,
}

#[cfg(windows)]
impl ShutdownSignals {
    pub(super) fn install() -> std::io::Result<Self> {
        Ok(Self {
            ctrl_c: tokio::signal::windows::ctrl_c()?,
        })
    }

    pub(super) async fn recv(mut self) {
        let _ = self.ctrl_c.recv().await;
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) struct ShutdownSignals;

#[cfg(not(any(unix, windows)))]
impl ShutdownSignals {
    pub(super) fn install() -> std::io::Result<Self> {
        Ok(Self)
    }

    pub(super) async fn recv(self) {
        std::future::pending::<()>().await
    }
}
