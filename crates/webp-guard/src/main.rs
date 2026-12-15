#[allow(dead_code)] // Removed once encoder/watcher call `decoder` in subsequent tasks.
mod decoder;
#[allow(dead_code)] // Removed once watcher calls `encoder` in Task 5.
mod encoder;
#[allow(dead_code)] // Removed once tray entrypoint wires `watcher` in Task 6.
mod watcher;

fn main() {}
