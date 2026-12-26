use std::collections::HashMap;
use std::sync::Mutex;
use tokio::task::AbortHandle;

// Query and lineage tabs have independent cancellation scopes. An older task
// can finish after its replacement has started, so cleanup checks the run ID.
#[derive(Default)]
pub struct TabJobs(Mutex<HashMap<String, (u64, AbortHandle)>>);

impl TabJobs {
    pub fn start(&self, tab: &str, run: u64, handle: AbortHandle) {
        let mut jobs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if jobs.get(tab).is_some_and(|(current, _)| *current > run) {
            handle.abort();
        } else if let Some((_, previous)) = jobs.insert(tab.to_owned(), (run, handle)) {
            previous.abort();
        }
    }

    pub fn finish(&self, tab: &str, run: u64) {
        let mut jobs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if jobs.get(tab).is_some_and(|(current, _)| *current == run) {
            jobs.remove(tab);
        }
    }

    pub fn cancel(&self, tab: &str) -> bool {
        let mut jobs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, handle)) = jobs.remove(tab) {
            handle.abort();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tab_job_tests {
    use super::TabJobs;
    use std::future::pending;

    #[tokio::test]
    async fn cancelling_one_trace_preserves_other_tabs() {
        let jobs = TabJobs::default();
        let first = tokio::spawn(pending::<()>());
        let (done, result) = tokio::sync::oneshot::channel();
        let second = tokio::spawn(result);
        jobs.start("trace-a", 1, first.abort_handle());
        jobs.start("trace-b", 2, second.abort_handle());
        assert!(jobs.cancel("trace-a"));
        assert!(first.await.unwrap_err().is_cancelled());
        assert!(!jobs.cancel("trace-a"));
        assert!(!jobs.cancel(""));
        done.send(42).unwrap();
        assert_eq!(second.await.unwrap().unwrap(), 42);
        jobs.finish("trace-b", 2);
        assert!(!jobs.cancel("trace-b"));
    }

    #[tokio::test]
    async fn replacing_a_trace_preserves_new_cancel_handle() {
        let jobs = TabJobs::default();
        let old = tokio::spawn(pending::<()>());
        let new = tokio::spawn(pending::<()>());
        jobs.start("trace", 1, old.abort_handle());
        jobs.start("trace", 2, new.abort_handle());
        assert!(old.await.unwrap_err().is_cancelled());
        jobs.finish("trace", 1);
        assert!(jobs.cancel("trace"));
        assert!(new.await.unwrap_err().is_cancelled());
    }
}
