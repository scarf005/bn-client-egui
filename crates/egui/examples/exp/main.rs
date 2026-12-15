//! An independent protocol-v1 client. The server is an executable, never a linked library.
mod menu;
mod model;
use clap::Parser;
use eframe::egui;
use std::path::{Path, PathBuf};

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
    /// Open the main menu this JSON file describes. Its entries replace --scenario and --state.
    #[arg(long, conflicts_with = "state")]
    menu: Option<PathBuf>,
    /// The bn-mapgen executable behind the map picker of the menu.
    #[arg(long, requires_all = ["menu", "map_root"])]
    mapgen: Option<PathBuf>,
    /// The BN checkout that --mapgen reads.
    #[arg(long, requires = "mapgen")]
    map_root: Option<PathBuf>,
}

enum Start {
    Game(Box<model::ExpGameModel>),
    Menu(menu::Descriptor),
}

/// The running game, drawn with the tiles of the BN checkout at `bn_root` if there is one.
fn game(
    model: model::ExpGameModel,
    bn_root: Option<&Path>,
) -> bn_client_egui::App<model::ExpGameModel> {
    let app = model::app(model);
    match bn_root {
        Some(path) => app.with_root(path.to_path_buf()),
        None => app,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Options::parse();
    let tools = args
        .mapgen
        .zip(args.map_root)
        .map(|(mapgen, root)| menu::Tools {
            mapgen,
            root,
            server: args.server.clone(),
        });
    let start = match &args.menu {
        Some(path) => Start::Menu(menu::Descriptor::load(path)?),
        None => Start::Game(Box::new(model::ExpGameModel::connect(
            &args.server,
            &args.scenario,
            args.state.as_deref(),
        )?)),
    };
    eframe::run_native(
        "Cataclysm-exp",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 960.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            model::configure(&cc.egui_ctx, args.bn_root.as_deref());
            Ok(match start {
                Start::Game(model) => Box::new(game(*model, args.bn_root.as_deref())),
                Start::Menu(descriptor) => Box::new(menu::Menu::new(menu::Setup {
                    descriptor,
                    server: args.server,
                    bn_root: args.bn_root,
                    tools,
                })),
            })
        }),
    )?;
    Ok(())
}
