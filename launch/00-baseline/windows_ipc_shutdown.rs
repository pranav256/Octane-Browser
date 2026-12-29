//! Exercise receiver-set teardown with completed and pending pipe reads.

use std::time::Duration;

use ipc_channel::ipc::{self, IpcReceiverSet};

fn main() {
    for _ in 0..100 {
        let (sender, receiver) = ipc::channel::<u32>().unwrap();
        let (_pending_sender, pending_receiver) = ipc::channel::<u32>().unwrap();
        let mut receivers = IpcReceiverSet::new().unwrap();
        receivers.add(receiver).unwrap();
        receivers.add(pending_receiver).unwrap();
        sender.send(42).unwrap();
        // Leave the completed read queued while the second read still needs cancellation.
        std::thread::sleep(Duration::from_millis(10));
        drop(receivers);
    }
    println!("receiver_set_shutdown cycles=100 completed_and_pending=true");
}
