mod audio;
mod config;
mod gguf;
mod intake;
mod library;
mod okf;
mod plugins;
mod shelf;
mod srt;
mod theme;
mod ui;

use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use dioxus::prelude::LaunchBuilder;

fn main() {
    let window = WindowBuilder::new()
        .with_title("Socioscope")
        .with_inner_size(LogicalSize::new(1520.0, 940.0))
        .with_min_inner_size(LogicalSize::new(160.0, 160.0));
    LaunchBuilder::new()
        .with_cfg(Config::new().with_window(window))
        .launch(ui::App);
}
