//! Child processes (git) started by the app: on Windows a desktop app that starts a
//! console program shows a console window for a moment unless it asks not to.

use std::process::Command;

/// A command that never opens a window of its own.
pub fn command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}
