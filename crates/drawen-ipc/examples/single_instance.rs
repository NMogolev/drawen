//! Demonstrates single-instance acquisition and argument handoff over a local
//! IPC socket.
//!
//! Run two terminals simultaneously:
//! ```text
//! cargo run -p drawen-ipc --example single_instance
//! cargo run -p drawen-ipc --example single_instance -- report.md --line=42
//! ```

use std::time::Duration;

use drawen_ipc::{HandoffMessage, SingleInstance};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app_id = "drawen-single-instance-demo";
    match SingleInstance::acquire_app(app_id)? {
        SingleInstance::Primary(primary) => {
            println!("Primary instance listening on {}", primary.endpoint());
            println!("Launch a second copy with arguments within 30 seconds...");
            match primary.recv_timeout(Duration::from_secs(30)) {
                Ok(handoff) => {
                    println!("Received handoff from secondary instance:");
                    println!("  cwd:  {:?}", handoff.cwd);
                    println!("  args: {:?}", handoff.args);
                }
                Err(err) if err.is_timeout() => {
                    println!("No secondary instance connected before timeout; exiting.");
                }
                Err(err) => return Err(err.into()),
            }
        }
        SingleInstance::Secondary(mut secondary) => {
            let msg = HandoffMessage::from_current_env();
            secondary.handoff(&msg, Duration::from_secs(2))?;
            println!("Forwarded {:?} to the running primary instance.", msg.args);
        }
    }
    Ok(())
}
