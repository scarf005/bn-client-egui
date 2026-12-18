//! An independent protocol-v1 client. The server is an executable, never a linked library.
mod menu;
mod model;
mod party;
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
    /// A mod directory for the server. Repeat it to load several in this order.
    #[arg(long = "mod", value_name = "PATH")]
    mods: Vec<PathBuf>,
    /// Show the route to a clicked square first. A second click there walks it, a right click clears it.
    #[arg(long)]
    preview_route: bool,
    /// Play with two players at this keyboard. --scenario is then a whole OpenParty request.
    #[arg(long, conflicts_with_all = ["menu", "state", "mods", "preview_route"])]
    coop: bool,
}

impl Options {
    fn server(&self) -> model::ServerCommand {
        model::ServerCommand {
            program: self.server.clone(),
            mods: self.mods.clone(),
        }
    }
}

enum Start {
    Game(Box<model::ExpGameModel>),
    Menu(menu::Descriptor),
    Party(party::Party),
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
    let server = args.server();
    let tools = args
        .mapgen
        .zip(args.map_root)
        .map(|(mapgen, root)| menu::Tools {
            mapgen,
            root,
            server: server.clone(),
        });
    let start = match &args.menu {
        Some(path) => Start::Menu(menu::Descriptor::load(path)?),
        None if args.coop => Start::Party(party::Party::open(&server, &args.scenario)?),
        None => {
            let model = model::ExpGameModel::load(model::GameFiles {
                server: &server,
                scenario: &args.scenario,
                state: args.state.as_deref(),
            })?;
            Start::Game(Box::new(model.with_route_preview(args.preview_route)))
        }
    };
    let title = match &start {
        Start::Party(party) => party.title(),
        _ => "Cataclysm-exp".to_owned(),
    };
    eframe::run_native(
        &title,
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 960.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            model::configure(&cc.egui_ctx, args.bn_root.as_deref());
            Ok(match start {
                Start::Game(model) => Box::new(game(*model, args.bn_root.as_deref())),
                Start::Menu(descriptor) => {
                    let menu = menu::Menu::new(menu::Setup {
                        descriptor,
                        server,
                        bn_root: args.bn_root,
                        tools,
                    });
                    Box::new(menu.with_route_preview(args.preview_route))
                }
                Start::Party(party) => Box::new(party),
            })
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(extra: &[&str]) -> Result<Options, clap::Error> {
        let required = ["exp", "--server", "/server", "--scenario", "/scenario.json"];
        Options::try_parse_from(required.iter().chain(extra))
    }

    #[test]
    fn mods_keep_their_order_and_leave_the_other_options_alone() {
        assert!(parse(&[]).unwrap().server().mods.is_empty());
        let args = parse(&[
            "--mod",
            "/mods/z",
            "--state",
            "/a.state",
            "--mod",
            "mods with spaces/a,b",
            "--mod=/mods/z",
        ])
        .unwrap();
        let server = args.server();
        let mods = ["/mods/z", "mods with spaces/a,b", "/mods/z"];
        assert_eq!(server.mods, mods.map(PathBuf::from));
        assert_eq!(server.program, Path::new("/server"));
        assert_eq!(args.state.as_deref(), Some(Path::new("/a.state")));
        assert!(parse(&["--mod"]).is_err());
        assert!(parse(&["--mod", "/a", "/b"]).is_err(), "one path each");
    }

    #[test]
    fn route_previews_are_off_unless_asked_for() {
        assert!(!parse(&[]).unwrap().preview_route);
        assert!(!parse(&["--menu", "/menu.json"]).unwrap().preview_route);
        assert!(parse(&["--preview-route"]).unwrap().preview_route);
        let menu = parse(&["--menu", "/menu.json", "--preview-route"]);
        assert!(menu.unwrap().preview_route);
    }

    #[test]
    fn coop_takes_no_save_mods_menu_or_route_preview() {
        assert!(!parse(&[]).unwrap().coop);
        assert!(parse(&["--coop"]).unwrap().coop);
        assert!(parse(&["--coop", "--bn-root", "/bn"]).unwrap().coop);
        for extra in [
            &["--state", "/a.state"][..],
            &["--mod", "/a"],
            &["--menu", "/menu.json"],
            &["--preview-route"],
        ] {
            let args = [&["--coop"][..], extra].concat();
            let error = parse(&args).err().expect("a conflict");
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
        }
    }
}
