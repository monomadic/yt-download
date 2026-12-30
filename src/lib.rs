//! Persistent downloads for Rust clients. No event loop, terminal or GUI required.
//! Queue operations touch disk. Run network and queue work off the UI thread.
//!
//! ```no_run
//! use yt_download::{Download, Manager};
//! # fn main() -> anyhow::Result<()> {
//! let queue = Manager::open_default()?;
//! let changes = queue.subscribe();
//! let id = queue.enqueue(Download::new("https://example.org/video", "clip.mkv"))?;
//! let worker = queue.spawn(2);
//! // On a background thread, forward fresh snapshots to your UI.
//! while !worker.is_finished() {
//!     if changes.recv_timeout(std::time::Duration::from_millis(250)).is_ok() {
//!         let jobs = queue.snapshot()?;
//!         // Deliver jobs to the view here.
//!     }
//! }
//! worker.join().expect("download worker panicked")?;
//! let final_jobs = queue.snapshot()?;
//! # Ok(())
//! # }
//! ```
mod manager;
pub mod native;
pub use manager::{
    Action, Backend, Browser, Download, Inspection, LogLine, Manager, Progress, Snapshot, State,
    inspect, inspect_with_artwork, inspect_with_log,
};
