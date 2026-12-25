#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{self, Write};

use bosun_app::native_download::{self, Reply, Status};

fn main() -> io::Result<()> {
    let authorized = std::env::args_os()
        .nth(1)
        .is_some_and(|origin| origin == native_download::ORIGIN);
    let reply = if authorized {
        match native_download::read_frame(io::stdin().lock()) {
            Ok(request) => {
                let debug_name = if cfg!(debug_assertions) {
                    std::env::var("BOSUN_NATIVE_TEST_PIPE").ok()
                } else {
                    None
                };
                native_download::forward(request, debug_name.as_deref())
                    .unwrap_or_else(|_| Reply::new(Status::Unavailable))
            }
            Err(_) => Reply::new(Status::Invalid),
        }
    } else {
        Reply::new(Status::Invalid)
    };
    let mut output = io::stdout().lock();
    native_download::write_frame(&mut output, &reply)?;
    output.flush()
}
