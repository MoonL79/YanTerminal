mod config;
mod input;
mod tabs;
mod terminal;
mod window;

fn main() -> std::io::Result<()> {
    let config = crate::config::load_config();
    let mut app = crate::window::App::new(&config)?;
    app.run();
    Ok(())
}
