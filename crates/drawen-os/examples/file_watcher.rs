//! Demonstrates native debounced filesystem watching delivering batches through
//! `drawen_tasks::UiDispatcher`.
//!
//! ```text
//! cargo run -p drawen-os --features fs-watch --example file_watcher -- .
//! ```

use std::{path::PathBuf, thread, time::Duration};

use drawen_os::{FsWatchConfig, FsWatcher};
use drawen_tasks::UiDispatcher;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let target = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);

    let (dispatcher, sender) = UiDispatcher::new(|| {
        // In a real Drawen window this calls `waker.wake()` from `attach_waker`.
    });

    let mut watcher = FsWatcher::start(
        FsWatchConfig::default()
            .with_debounce(Duration::from_millis(120))
            .with_max_batch_events(256),
        sender,
    )?;
    watcher.watch(&target, true)?;
    println!(
        "Watching {} (recursive). Modify files for the next 15 seconds...",
        target.display()
    );

    for _ in 0..150 {
        for batch in dispatcher.drain() {
            println!(
                "Batch: {} event(s), {} dropped",
                batch.events.len(),
                batch.dropped
            );
            for event in batch.events {
                println!("  {:?}: {:?}", event.kind, event.paths);
            }
        }
        thread::sleep(Duration::from_millis(100));
    }

    watcher.stop();
    Ok(())
}
