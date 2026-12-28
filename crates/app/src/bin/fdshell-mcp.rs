//! Small stdio companion. All access decisions and tools remain in the desktop.
#![windows_subsystem = "windows"]

#[path = "../mcp/wire.rs"]
mod wire;

fn main() {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--mcp") {
        wire::bridge();
    }
}
