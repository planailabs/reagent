//! What a task does to its checkout, on the machine the checkout is on.
//! Each operation is a whole one (a search, not its file reads) and plain
//! data, so it can be asked of another machine.

pub mod edit;
pub mod files;

pub use files::{FileCall, FileOp, Refused};

/// Where a checkout is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    /// This process's.
    Here,
}

impl Machine {
    pub async fn file(&self, call: FileCall) -> Result<String, Refused> {
        match self {
            // Disk work: off the async threads.
            Machine::Here => tokio::task::spawn_blocking(move || files::run(&call)).await.map_err(|e| Refused::Failed(e.to_string()))?,
        }
    }
}
