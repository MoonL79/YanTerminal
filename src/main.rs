mod config;
mod input;
mod tabs;
mod terminal;
mod window;

fn main() -> std::io::Result<()> {
    // WIC (background image decoding) needs COM initialized on this thread.
    // Called once at process start; a failed init (e.g. already initialized
    // with a different concurrency model) is non-fatal — D2D/DWrite do not
    // require it, only CoCreateInstance does.
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }

    let config = crate::config::load_config();
    let mut app = crate::window::App::new(&config)?;
    app.run();
    Ok(())
}
