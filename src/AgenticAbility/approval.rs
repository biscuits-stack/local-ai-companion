use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::Duration;

use crate::backend::BackendEvent;

/// Pending human verification prompt displayed in the UI before executing an agentic action.
#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    pub id: u64,
    pub tool_name: String,
    pub command: String,
    pub reason: String,
    pub working_dir: String,
    pub risk_notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Allow,
    Deny(String),
}

struct PendingWaiter {
    id: u64,
    tx: Sender<ApprovalDecision>,
}

/// Thread-safe synchronization gate between the backend tool runner and the egui UI thread.
pub struct ApprovalGate {
    next_id: AtomicU64,
    pending: Mutex<Option<PendingWaiter>>,
}

impl ApprovalGate {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            pending: Mutex::new(None),
        }
    }

    /// Emits `BackendEvent::ApprovalRequested` and blocks the calling worker thread until
    /// `respond()` or `cancel_all()` is called, or an optional `timeout` elapses.
    pub fn request_approval(
        &self,
        tool_name: String,
        command: String,
        reason: String,
        working_dir: String,
        risk_notes: Vec<String>,
        event_tx: &Sender<BackendEvent>,
        timeout: Option<Duration>,
    ) -> ApprovalDecision {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx): (Sender<ApprovalDecision>, Receiver<ApprovalDecision>) = channel();

        if let Ok(mut guard) = self.pending.lock() {
            if let Some(prev) = guard.take() {
                let _ = prev.tx.send(ApprovalDecision::Deny(
                    "Superseded by a newer approval request.".to_string(),
                ));
            }
            *guard = Some(PendingWaiter { id, tx });
        }

        let req = ApprovalRequest {
            id,
            tool_name,
            command,
            reason,
            working_dir,
            risk_notes,
        };
        if event_tx.send(BackendEvent::ApprovalRequested(req)).is_err() {
            self.clear_if_id(id);
            return ApprovalDecision::Deny("UI event channel closed.".to_string());
        }

        match timeout {
            Some(dur) => match rx.recv_timeout(dur) {
                Ok(decision) => decision,
                Err(_) => {
                    self.clear_if_id(id);
                    ApprovalDecision::Deny("Timed out waiting for human approval.".to_string())
                }
            },
            None => match rx.recv() {
                Ok(decision) => decision,
                Err(_) => {
                    self.clear_if_id(id);
                    ApprovalDecision::Deny("Approval channel closed.".to_string())
                }
            },
        }
    }

    /// Resolves the pending waiter from the UI thread without going through the worker command queue.
    pub fn respond(&self, request_id: u64, decision: ApprovalDecision) -> bool {
        if let Ok(mut guard) = self.pending.lock() {
            if guard.as_ref().map(|w| w.id == request_id).unwrap_or(false) {
                if let Some(waiter) = guard.take() {
                    let _ = waiter.tx.send(decision);
                    return true;
                }
            }
        }
        false
    }

    /// Unblocks any awaiting request during application shutdown.
    pub fn cancel_all(&self) {
        if let Ok(mut guard) = self.pending.lock() {
            if let Some(waiter) = guard.take() {
                let _ = waiter.tx.send(ApprovalDecision::Deny(
                    "Application shutting down.".to_string(),
                ));
            }
        }
    }

    fn clear_if_id(&self, request_id: u64) {
        if let Ok(mut guard) = self.pending.lock() {
            if guard.as_ref().map(|w| w.id == request_id).unwrap_or(false) {
                *guard = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn allow_and_deny_decisions_unblock_waiter() {
        let gate = Arc::new(ApprovalGate::new());
        let (ev_tx, ev_rx) = channel();

        let gate_clone = Arc::clone(&gate);
        let handle = thread::spawn(move || {
            gate_clone.request_approval(
                "run_command".to_string(),
                "echo hi".to_string(),
                "test".to_string(),
                "sandbox".to_string(),
                Vec::new(),
                &ev_tx,
                Some(Duration::from_secs(5)),
            )
        });

        let req = match ev_rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            BackendEvent::ApprovalRequested(r) => r,
            other => panic!("unexpected event: {other:?}"),
        };
        assert!(gate.respond(req.id, ApprovalDecision::Allow));
        assert_eq!(handle.join().unwrap(), ApprovalDecision::Allow);
    }

    #[test]
    fn cancel_all_denies_pending_waiter() {
        let gate = Arc::new(ApprovalGate::new());
        let (ev_tx, ev_rx) = channel();

        let gate_clone = Arc::clone(&gate);
        let handle = thread::spawn(move || {
            gate_clone.request_approval(
                "run_command".to_string(),
                "dir".to_string(),
                "test".to_string(),
                "sandbox".to_string(),
                Vec::new(),
                &ev_tx,
                Some(Duration::from_secs(5)),
            )
        });

        let _ = ev_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        gate.cancel_all();
        assert!(matches!(handle.join().unwrap(), ApprovalDecision::Deny(_)));
    }
}
