//! An independent protocol-v1 client. The server is an executable, never a linked library.
mod model;
use clap::Parser;
use eframe::egui;
use std::path::PathBuf;

#[derive(Parser)]
struct Options {
    #[arg(long)]
    server: PathBuf,
    #[arg(long)]
    scenario: PathBuf,
    #[arg(long)]
    bn_root: Option<PathBuf>,
    #[arg(long)]
    state: Option<PathBuf>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Options::parse();
    let model = model::ExpGameModel::connect(&args.server, &args.scenario, args.state.as_deref())?;
    eframe::run_native(
        "Cataclysm-exp",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 960.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            model::configure(&cc.egui_ctx, args.bn_root.as_deref());
            let app = model::app(model);
            Ok(Box::new(match args.bn_root {
                Some(path) => app.with_root(path),
                None => app,
            }))
        }),
    )?;
    Ok(())
}
