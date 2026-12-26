//! Everything the shell asks of Windows, one module per feature.
//!
//! Slow or blocking calls run on worker threads and report back through a `Post` closure.
//! Nothing here knows about the interface.
#[cfg(windows)]
pub mod agents;
#[cfg(windows)]
pub mod apps;
#[cfg(windows)]
pub mod audio;
#[cfg(windows)]
pub mod clipboard;
#[cfg(windows)]
pub mod files;
#[cfg(windows)]
pub mod image;
#[cfg(windows)]
pub mod keys;
#[cfg(windows)]
pub mod media;
#[cfg(windows)]
pub mod net;
#[cfg(windows)]
pub mod notify;
#[cfg(windows)]
pub mod power;
#[cfg(windows)]
pub mod privacy;
#[cfg(windows)]
pub mod sqlite;
#[cfg(windows)]
pub mod stats;
#[cfg(windows)]
pub mod taskbar;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod util;
#[cfg(windows)]
pub mod wallpaper;
#[cfg(windows)]
pub mod web;
#[cfg(windows)]
pub mod wins;

#[cfg(windows)]
use std::sync::Arc;

/// How a worker thread reports back.
#[cfg(windows)]
pub type Post<T> = Arc<dyn Fn(T) + Send + Sync>;

#[cfg(windows)]
pub use windows::core::{Error, Result};

mod records;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
