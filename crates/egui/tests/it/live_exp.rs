//! Optional end-to-end checks with the external Rust server and the orchard scenario.
#[path = "../../examples/exp/model.rs"]
mod model;
use bn_client_egui::{App, GameModel, Pos};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use model::ExpGameModel;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

type H = Harness<'static, App<ExpGameModel>>;

fn path(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("set {name}"))
        .into()
}

fn open(tiles: bool) -> H {
    open_scenario(tiles, &path("EXP_SCENARIO"))
}

fn open_scenario(tiles: bool, scenario: &std::path::Path) -> H {
    open_session(tiles, scenario, None)
}

fn open_session(tiles: bool, scenario: &std::path::Path, state: Option<&std::path::Path>) -> H {
    let model = ExpGameModel::connect(&path("EXP_SERVER"), scenario, state).unwrap();
    let app = model::app(model);
    let root = tiles.then(|| path("EXP_ROOT"));
    let app = match &root {
        Some(root) => app.with_root(root.clone()),
        None => app,
    };
    let mut setup = false;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 960.))
        .wgpu()
        .build_ui_state(
            move |ui, app: &mut App<ExpGameModel>| {
                if !std::mem::replace(&mut setup, true) {
                    model::configure(ui.ctx(), root.as_deref());
                    assert!(ui.ctx().global_style().visuals.dark_mode);
                    assert_eq!(
                        ui.ctx().global_style().visuals.panel_fill,
                        egui::Color32::BLACK
                    );
                }
                app.show(ui);
            },
            app,
        );
    let start = Instant::now();
    h.run_steps(4);
    if tiles {
        while !h.state().display().ready() || h.state().display().loading() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "UDP did not load"
            );
            std::thread::sleep(Duration::from_millis(5));
            h.run_steps(1);
        }
        h.run_steps(3);
        let display = h.state().display();
        eprintln!(
            "UDP: {} sheets, {} sprites, ready after {:?}",
            display.tileset().unwrap().0.sheets.len(),
            display.drawn(),
            start.elapsed()
        );
        assert!(display.drawn() > 100);
    } else {
        assert!(!h.state().display().tiles());
    }
    h
}
fn settle(h: &mut H) {
    h.run_steps(3);
    let start = Instant::now();
    while h.state().model.busy() {
        assert!(start.elapsed() < Duration::from_secs(10), "server stalled");
        std::thread::sleep(Duration::from_millis(1));
        h.run_steps(1);
    }
    h.run_steps(3);
}
fn key(h: &mut H, k: &str) {
    h.event(egui::Event::Text(k.to_owned()));
    settle(h);
}
fn at(h: &H) -> Pos {
    h.state().model.player() + h.state().model.origin()
}
fn shot(h: &mut H, name: &str) {
    if let (Some(dir), Ok(stage)) = (std::env::var_os("EXP_FRAMES"), name.parse::<usize>()) {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        for step in 0..12 {
            h.run_steps(1);
            h.render()
                .unwrap()
                .save(dir.join(format!("{:04}.png", stage * 12 + step)))
                .unwrap();
        }
    }
    let image = h.render().unwrap();
    if let Some(dir) = std::env::var_os("SHOT_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        image
            .save(PathBuf::from(dir).join(format!("{name}.png")))
            .unwrap();
    }
}
fn window(h: &H, title: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::Window, title);
}

#[test]
#[ignore = "requires EXP_SERVER, EXP_SCENARIO, EXP_ROOT and a Vulkan adapter"]
fn orchard_windows_and_rollback() {
    let mut h = open(true);
    let start = at(&h);
    let initial = h.state().model.inventory_ids();
    let initial_status = h.state().model.sidebar();
    let flashlight = h.state().model.inventory()[0].clone();
    let player_cell = |h: &H| h.state().model.cell(h.state().model.player());
    let appearance = player_cell(&h);
    shot(&mut h, "00");
    key(&mut h, "i");
    window(&h, "Inventory");
    shot(&mut h, "01");
    for n in 1..=2 {
        h.key_press(egui::Key::ArrowRight);
        settle(&mut h);
        assert_eq!(at(&h), start + Pos { x: n, y: 0 });
        window(&h, "Inventory");
        shot(&mut h, &format!("0{}", n + 1));
    }
    key(&mut h, "@");
    window(&h, "Character");
    shot(&mut h, "04");
    key(&mut h, "h");
    assert_eq!(at(&h), start + Pos { x: 1, y: 0 });
    window(&h, "Inventory");
    window(&h, "Character");
    shot(&mut h, "05");
    key(&mut h, "@");
    h.get_by_label(&format!("Drop {flashlight}")).click();
    settle(&mut h);
    assert_eq!(h.state().model.ground_ids(), ["flashlight"]);
    assert!(player_cell(&h).layers.iter().any(|layer| layer.item));
    shot(&mut h, "06");
    h.get_by_label(&format!("Pick up {flashlight}")).click();
    settle(&mut h);
    assert_eq!(h.state().model.inventory_ids(), initial);
    assert!(!player_cell(&h).layers.iter().any(|layer| layer.item));
    shot(&mut h, "07");
    key(&mut h, "i");
    key(&mut h, "S");
    assert!(h.state().model.sidebar()[0][0].text.starts_with("Day 2"));
    shot(&mut h, "08");
    key(&mut h, "R");
    assert_eq!(at(&h), start);
    assert_eq!(h.state().model.sidebar(), initial_status);
    assert_eq!(h.state().model.inventory_ids(), initial);
    assert_eq!(player_cell(&h), appearance);
    shot(&mut h, "09");
}

#[test]
#[ignore = "requires EXP_SERVER, EXP_SCENARIO and a Vulkan adapter"]
fn ascii_burst_preserves_step_order_without_a_tileset() {
    let mut h = open(false);
    let start = at(&h);
    key(&mut h, "i");
    for n in 0..16 {
        key(&mut h, "llhhllhhllhhllhh");
        assert_eq!(at(&h), start);
        window(&h, "Inventory");
        assert!(h.state().model.sidebar()[0][0].text.contains(&format!(
            "{:02}:{:02}",
            16 * (n + 1) / 60,
            16 * (n + 1) % 60
        )));
    }
    key(&mut h, "i");
    shot(&mut h, "ascii");
    h.set_size(egui::vec2(960.0, 640.0));
    key(&mut h, "i");
    window(&h, "Inventory");
    shot(&mut h, "narrow");
}

#[test]
#[ignore = "requires EXP_SERVER, EXP_ROOT and a Vulkan adapter"]
fn crowded_view_and_full_inventory() {
    use serde_json::json;
    // A packed 63x63 view with one free lane. No simulation shortcuts in the client.
    let rows = (0..65)
        .map(|y| {
            if y == 0 || y == 64 {
                "#".repeat(65)
            } else {
                format!("#{}#", ".".repeat(63))
            }
        })
        .collect::<Vec<_>>();
    let spawns = (1..64)
        .filter(|y| *y != 32)
        .flat_map(|y| (1..64).map(move |x| [x, y, 0]))
        .take(3840)
        .collect::<Vec<_>>();
    let inventory = (0..256)
        .map(|n| {
            json!({"id":format!("id-{n}"),
        "name":format!("Stack {n}"),"mass_g":1})
        })
        .collect::<Vec<_>>();
    let setup = json!({"session":"crowded","position":[32,32,0],
        "crowd":{"npcs":3072,"monsters":768,"z":0},"handlers":[],"freezers":null,
        "district":{"rows":rows,"spawns":spawns,"inventory":inventory}});
    let dir = crate::common::scratch("exp-crowd");
    let scenario = dir.join("crowded.json");
    std::fs::write(&scenario, serde_json::to_vec(&setup).unwrap()).unwrap();
    let mut h = open_scenario(true, &scenario);
    assert_eq!(h.state().model.inventory().len(), 256);
    assert_eq!(h.state().model.size(), Pos { x: 63, y: 63 });
    let initial = at(&h);
    key(&mut h, "i");
    key(&mut h, "@");
    window(&h, "Inventory");
    window(&h, "Character");
    shot(&mut h, "dense");
    let mut ui = Vec::new();
    for _ in 0..100 {
        let t = Instant::now();
        h.run_steps(1);
        ui.push(t.elapsed().as_micros());
    }
    ui.sort_unstable();
    let mut taps = Vec::new();
    for n in 0..100 {
        let right = n % 2 == 0;
        let t = Instant::now();
        h.key_press(if right {
            egui::Key::ArrowRight
        } else {
            egui::Key::ArrowLeft
        });
        h.run_steps(1);
        while h.state().model.busy() {
            assert!(t.elapsed() < Duration::from_secs(10));
            h.run_steps(1);
        }
        taps.push(t.elapsed().as_micros());
        assert_eq!(
            at(&h),
            initial
                + Pos {
                    x: i32::from(right),
                    y: 0
                }
        );
    }
    taps.sort_unstable();
    window(&h, "Inventory");
    window(&h, "Character");
    eprintln!(
        "3840 actors, 256 items, {} drawn sprites. UI p50/p95/p99 {:?} us. Key to applied view {:?} us.",
        h.state().display().drawn(),
        [ui[49], ui[94], ui[98]],
        [taps[49], taps[94], taps[98]]
    );
}

#[test]
#[ignore = "requires EXP_SERVER and EXP_SCENARIO"]
fn a_saved_session_resumes_with_the_same_items_and_coordinates() {
    let dir = crate::common::scratch("exp-save");
    let state = dir.join("orchard.state");
    let connect =
        || ExpGameModel::connect(&path("EXP_SERVER"), &path("EXP_SCENARIO"), Some(&state)).unwrap();
    let mut model = connect();
    let before = model.player() + model.origin();
    assert!(model.press("l"));
    let settle = |model: &mut ExpGameModel| {
        let start = Instant::now();
        while model.busy() {
            assert!(start.elapsed() < Duration::from_secs(5));
            model.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    settle(&mut model);
    model.drop_item("flashlight");
    settle(&mut model);
    let expected = model.sidebar();
    assert_eq!(model.ground_ids(), ["flashlight"]);
    drop(model);
    let mut restored = connect();
    assert_eq!(restored.sidebar(), expected);
    assert_eq!(
        restored.player() + restored.origin(),
        before + Pos { x: 1, y: 0 }
    );
    assert_eq!(restored.ground_ids(), ["flashlight"]);
    assert!(restored.press("R"));
    settle(&mut restored);
    assert_eq!(restored.player() + restored.origin(), before);
    assert!(restored.ground().is_empty());
    assert!(restored.inventory_ids().iter().any(|i| i == "flashlight"));
}

#[test]
#[ignore = "requires EXP_SERVER, EXP_SCENARIO and a Vulkan adapter"]
fn sidebar_options_and_context_keys() {
    let mut h = open(false);
    let start = at(&h);
    let first = h.state().map_squares().unwrap();
    assert!(h.query_by_label("Drop Flashlight").is_none());
    for hint in ["Press ", "Ctrl+P", "You are in ", "are in the area."] {
        assert!(h.query_by_label_contains(hint).is_none(), "{hint}");
    }
    let pos = egui::pos2(1250., 100.);
    h.hover_at(pos);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(1);
    }
    settle(&mut h);
    h.get_by_label("Actions");
    h.get_by_label("Client settings").click();
    settle(&mut h);
    window(&h, "Client settings");
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(h.query_by_label("Actions").is_none());
    key(&mut h, "}");
    window(&h, "Client settings");
    h.get_by_label("Narrow sidebar").click();
    settle(&mut h);
    h.get_by_label("Newest message at the top").click();
    settle(&mut h);
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert_eq!(at(&h), start);
    assert!(h.state().map_squares().unwrap().center().x > first.center().x + 40.);
    key(&mut h, "d");
    window(&h, "Inventory");
    let flashlight = h.state().model.inventory()[0].clone();
    h.get_by_label(&format!("Drop {flashlight}")).click();
    settle(&mut h);
    key(&mut h, "g");
    assert!(h.state().model.ground_ids().is_empty());
    key(&mut h, "i");
    key(&mut h, "D");
    h.get_by_label("You drink 250 mL of water.");
    key(&mut h, "E");
    h.get_by_label("You eat from the food supply.");
    for _ in 0..5 {
        key(&mut h, "k");
    }
    key(&mut h, "o");
    h.get_by_label("You open the door.");
    key(&mut h, "c");
    h.get_by_label("You close the door.");
    key(&mut h, "R");
    assert!(h.query_by_label("You close the door.").is_none());
    assert_eq!(at(&h), start);
}

#[test]
#[ignore = "requires EXP_SERVER and a Vulkan adapter"]
fn vertical_input_and_rewind_use_the_servers_current_layer() {
    let dir = crate::common::scratch("exp-levels");
    let scenario = dir.join("levels.json");
    let setup = serde_json::json!({
        "session":"levels", "position":[2,1,100000],
        "crowd":{"npcs":1,"monsters":0,"z":100000},
        "district":{
            "rows":["######","#_<__#","#____#","######"], "spawns":[[1,2,100000]],
            "layers":[{"z":100001,"rows":["######","#_>+_#","#____#","######"]}]
        }
    });
    std::fs::write(&scenario, serde_json::to_vec(&setup).unwrap()).unwrap();
    let mut h = open_scenario(false, &scenario);
    let initial = h.state().model.sidebar();
    assert!(h.state().model.key_bound("<"));
    key(&mut h, "<");
    assert!(h.state().model.key_bound(">"));
    assert!(h.state().model.key_bound("o"));
    key(&mut h, "o");
    h.get_by_label("You open the door.");
    key(&mut h, ">");
    assert!(h.state().model.key_bound("<"));
    assert!(!h.state().model.key_bound("c"));
    key(&mut h, "R");
    assert_eq!(h.state().model.sidebar(), initial);
}

#[test]
#[ignore = "requires EXP_SERVER, EXP_CENTER, EXP_ROOT and a Vulkan adapter"]
fn center_palette_and_rollback() {
    let mut h = open_scenario(true, &path("EXP_CENTER"));
    let start = at(&h);
    let initial = h.state().model.sidebar();
    let cell = |h: &H| h.state().model.cell(h.state().model.player());
    let before = cell(&h);
    shot(&mut h, "center");
    h.key_press(egui::Key::ArrowRight);
    settle(&mut h);
    assert_eq!(at(&h), start + Pos { x: 1, y: 0 });
    key(&mut h, "R");
    assert_eq!(at(&h), start);
    assert_eq!(h.state().model.sidebar(), initial);
    assert_eq!(cell(&h), before);
}

#[test]
#[ignore = "requires EXP_STAIRS, EXP_SERVER, EXP_SCENARIO, EXP_ROOT and a Vulkan adapter"]
fn cellar_arrivals_replay_on_the_correct_floor() {
    let copy = crate::common::scratch("exp-arrivals").join("stairs.state");
    std::fs::copy(path("EXP_STAIRS"), &copy).unwrap();
    let mut h = open_session(true, &path("EXP_SCENARIO"), Some(&copy));
    let landing = |h: &H| {
        h.state()
            .model
            .cell(h.state().model.player() + Pos { x: 4, y: 0 })
    };
    let start = landing(&h);
    let status = h.state().model.sidebar();
    key(&mut h, ">");
    assert!(h.state().model.key_bound("<"));
    let below = landing(&h);
    key(&mut h, ".");
    assert_ne!(landing(&h), below);
    key(&mut h, "<");
    assert_eq!(landing(&h), start);
    key(&mut h, "........");
    assert_ne!(landing(&h), start);
    let arrival = landing(&h);
    shot(&mut h, "stairs");
    key(&mut h, "R");
    assert_eq!(landing(&h), start);
    assert_eq!(h.state().model.sidebar(), status);
    key(&mut h, "...........");
    assert_eq!(landing(&h), arrival);
}

/// One primary click on the view square `at`, without waiting for the server.
fn click_square(h: &mut H, at: Pos) {
    let map = h.state().map_squares().unwrap();
    let cell = map.width() / h.state().model.size().x as f32;
    let pos = map.min + egui::vec2(at.x as f32 + 0.5, at.y as f32 + 0.5) * cell;
    h.hover_at(pos);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(1);
    }
}

#[test]
#[ignore = "requires EXP_SERVER, EXP_SCENARIO and a Vulkan adapter"]
fn a_click_walks_to_the_square_and_rewind_returns() {
    let mut h = open(false);
    let start = at(&h);
    let status = h.state().model.sidebar();
    // Open gravel up the orchard path, off both axes of the start.
    let target = Pos { x: 30, y: 20 };
    assert!(start.x != target.x && start.y != target.y);
    let view = target - h.state().model.origin();
    let cell = h.state().model.cell(view);
    assert_eq!(cell.glyph, ':');
    assert!(!cell.layers.iter().any(|layer| layer.creature));
    click_square(&mut h, view);
    settle(&mut h);
    assert_eq!(at(&h), target);
    assert_ne!(h.state().model.sidebar(), status);
    key(&mut h, "R");
    assert_eq!(at(&h), start);
    assert_eq!(h.state().model.sidebar(), status);
}

/// A stand-in server that records what the client sends, rejects the first action and accepts the rest.
/// While the file `hold` exists, an action waits for a line from the pipe `gate`.
/// The lines of the file `routes` answer the questions for routes, one each.
#[cfg(unix)]
const RECORDER: &str = r#"#!/bin/sh
dir=${0%/*}
mkfifo "$dir/gate"
frame=before
refused=
asked=0
while IFS= read -r line; do
    case $line in
    *'"op":"Hello"'*) echo '{"version":1}' ;;
    *'"op":"Query"'*) echo '{"state":{}}' ;;
    *'"op":"Desktop"'*) cat "$dir/$frame" ;;
    *'"op":"Route"'*)
        printf '%s\n' "$line" >> "$dir/sent"
        asked=$((asked + 1))
        sed -n "${asked}p" "$dir/routes"
        ;;
    *)
        printf '%s\n' "$line" >> "$dir/sent"
        if [ -e "$dir/hold" ]; then read -r _ < "$dir/gate"; fi
        if [ -z "$refused" ]; then
            refused=1
            echo '{"status":"Rejected","detail":"No way through."}'
        else
            frame=after
            echo '{"status":"Completed"}'
        fi
        ;;
    esac
done
"#;

/// A view of grass the stand-in server answers with.
#[cfg(unix)]
struct Grass {
    revision: u64,
    origin: [i32; 3],
    size: Pos,
    /// The view square the player stands on.
    player: Pos,
}

#[cfg(unix)]
fn desktop(view: &Grass) -> String {
    use serde_json::{Value, json};
    let labels = [
        "inventory",
        "character",
        "take",
        "drop",
        "ground",
        "log",
        "player",
        "worn",
        "carried",
        "sidebar_heading",
        "narrow",
        "minimap",
        "compass",
        "newest",
        "limbs",
        "mass",
    ]
    .map(|key| (key.to_owned(), json!(key)));
    let labels = Value::Object(labels.into_iter().collect());
    let Grass { origin, size, .. } = view;
    let [x, y, z] = origin;
    let frame = json!({"frame":{
        "session":"click","actor":"player","epoch":3,"revision":view.revision,
        "position":[x + view.player.x, y + view.player.y, z],
        "viewport":{"origin":origin,"rows":vec![".".repeat(size.x as usize); size.y as usize],
            "palette":{".":"t_grass"},"actors":[],"inventory":null},
        "bindings":[{"id":"RIGHT","name":"East","keys":["l"],
            "action":{"kind":"Move","delta":[1,0,0]}}],
        "readouts":{},"history":[],"bearings":[],"status":[],"character":[],"carried":[],
        "terrain_below":{},"labels":labels
    }});
    format!("{frame}\n")
}

#[cfg(unix)]
struct StandIn<'a> {
    /// Where the server keeps its files.
    dir: &'a std::path::Path,
    /// The size of the client's window.
    window: egui::Vec2,
    /// What the server shows before and after it accepts an action.
    views: [Grass; 2],
    /// What the server answers to each question for a route. Without it the client asks for none.
    routes: Option<&'a [serde_json::Value]>,
}

/// The client on the stand-in server.
#[cfg(unix)]
fn open_stand_in(stand_in: StandIn) -> H {
    use std::os::unix::fs::PermissionsExt;
    let StandIn {
        dir,
        window,
        views,
        routes,
    } = stand_in;
    let replies = routes.unwrap_or_default().iter();
    let replies: String = replies.map(|reply| format!("{reply}\n")).collect();
    std::fs::write(dir.join("routes"), replies).unwrap();
    for (name, view) in ["before", "after"].iter().zip(&views) {
        std::fs::write(dir.join(name), desktop(view)).unwrap();
    }
    let server = dir.join("server");
    std::fs::write(&server, RECORDER).unwrap();
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
    let model = ExpGameModel::connect(&server, &dir.join("unused"), None).unwrap();
    let model = model.with_route_preview(routes.is_some());
    let mut h: H = Harness::builder().with_size(window).build_ui_state(
        |ui, app: &mut App<ExpGameModel>| app.show(ui),
        model::app(model),
    );
    h.run_steps(4);
    h
}

/// The requests the stand-in server in `dir` was sent after the first view.
#[cfg(unix)]
fn recorded(dir: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(dir.join("sent"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[cfg(unix)]
#[test]
fn a_view_cut_at_the_worlds_edge_keeps_the_player_on_the_screen() {
    let dir = crate::common::scratch("exp-edge");
    // The player at (254, 6) sees 31 squares either way, but the world starts at y = 0. Then one amid the world.
    let cut = Grass {
        revision: 7,
        origin: [223, 0, 0],
        size: Pos { x: 63, y: 38 },
        player: Pos { x: 31, y: 6 },
    };
    let whole = Grass {
        revision: 8,
        origin: [223, 50, 0],
        size: Pos { x: 63, y: 63 },
        player: Pos { x: 31, y: 31 },
    };
    let mut h = open_stand_in(StandIn {
        dir: &dir,
        window: egui::vec2(1120., 720.),
        views: [cut, whole],
        routes: None,
    });
    // Three steps closer, the 16 point squares of the ASCII map are about as large as those of a 32 pixel tileset.
    let room = h.get_by_label("Map").rect();
    h.hover_at(room.center());
    h.run_steps(2);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 3.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(3);

    let layout = |h: &H| {
        let model = &h.state().model;
        let (map, me) = (h.state().map_squares().unwrap(), model.player());
        let cell = map.width() / model.size().x as f32;
        assert!((cell - 31.25).abs() < 0.01, "{cell}");
        let me = map.min + egui::vec2(me.x as f32, me.y as f32) * cell;
        let me = egui::Rect::from_min_size(me, egui::Vec2::splat(cell));
        (h.get_by_label("Map").rect(), map, me)
    };
    let (room, map, me) = layout(&h);
    assert!(room.contains_rect(me), "{me:?} in {room:?}");
    assert!(
        map.expand(0.01).contains_rect(room),
        "{map:?} fills {room:?}"
    );
    assert!((map.top() - room.top()).abs() < 0.01, "{map:?} in {room:?}");
    assert!((me.center().x - room.center().x).abs() < 0.01, "{me:?}");

    // What the pointer names and what a click asks for is the square under it.
    let at = Pos { x: 37, y: 6 };
    click_square(&mut h, at);
    settle(&mut h);
    h.get_by_label_contains("Cursor (260, 6)");
    click_square(&mut h, at);
    settle(&mut h);
    let target = serde_json::json!({"kind":"Travel","target":[260, 6, 0]});
    let sent = recorded(&dir);
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|r| r["action"] == target), "{sent:?}");

    let (room, _, me) = layout(&h);
    assert_eq!(h.state().model.player(), Pos { x: 31, y: 31 });
    assert!(me.center().distance(room.center()) < 0.01, "{me:?}");
}

#[cfg(unix)]
const SIZE: Pos = Pos { x: 9, y: 7 };

/// Two views of `SIZE` below ground. The first straddles x = 0, the second lies elsewhere.
#[cfg(unix)]
fn open_below(dir: &std::path::Path, routes: Option<&[serde_json::Value]>) -> H {
    let view = |revision, origin| Grass {
        revision,
        origin,
        size: SIZE,
        player: Pos { x: 4, y: 3 },
    };
    open_stand_in(StandIn {
        dir,
        window: egui::vec2(1440., 960.),
        views: [view(7, [-5, 120, -2]), view(8, [-9, 117, -2])],
        routes,
    })
}

#[cfg(unix)]
#[test]
fn a_map_click_sends_one_absolute_travel_target() {
    use serde_json::json;

    let dir = crate::common::scratch("exp-click");
    let mut h = open_below(&dir, None);

    let click = |h: &mut H, at: Pos| {
        click_square(h, at);
        settle(h);
    };
    let last = SIZE - Pos { x: 1, y: 1 };
    let start = at(&h);
    click(&mut h, last);
    // A refusal is shown, leaves the view alone and does not stop the next click.
    h.get_by_label("No way through.");
    assert_eq!(at(&h), start);
    click(&mut h, Pos { x: 0, y: 0 });
    assert!(h.query_by_label("No way through.").is_none());
    assert_eq!(h.state().model.origin(), Pos { x: -9, y: 117 });
    click(&mut h, last);

    // Squares outside the view send nothing.
    let model = &mut h.state_mut().model;
    model.travel(Pos { x: -1, y: 0 });
    model.travel(SIZE);
    assert!(!model.busy());

    // While a command runs, another click neither sends nor moves the marker, and keys wait.
    let sent_to = Pos { x: 1, y: 2 };
    std::fs::write(dir.join("hold"), "").unwrap();
    click_square(&mut h, sent_to);
    assert!(h.state().model.busy());
    let first = h.state().marker();
    click_square(&mut h, Pos { x: 6, y: 2 });
    let second = h.state().marker();
    assert!(h.state_mut().model.press("l"));
    // Release the server before judging the markers, so a failure leaves no blocked process.
    std::fs::write(dir.join("gate"), "\n").unwrap();
    std::fs::remove_file(dir.join("hold")).unwrap();
    settle(&mut h);
    assert_eq!([first, second], [Some(sent_to); 2]);
    assert_eq!(h.state().marker(), None);

    let sent = recorded(&dir);
    let travel = |target: [i32; 3]| json!({"kind":"Travel","target":target});
    let actions: Vec<_> = sent.iter().map(|r| r["action"].clone()).collect();
    assert_eq!(
        actions,
        [
            travel([3, 126, -2]),
            travel([-5, 120, -2]),
            travel([-1, 123, -2]),
            travel([-8, 119, -2]),
            json!({"kind":"Move","delta":[1,0,0]}),
        ]
    );
    let revisions: Vec<_> = sent.iter().map(|r| r["expect_revision"].clone()).collect();
    assert_eq!(revisions, [7, 7, 8, 8, 8]);
    assert!(sent.iter().all(|r| r["op"] == "Submit" && r["epoch"] == 3));
}

#[cfg(unix)]
#[test]
fn a_previewed_route_is_walked_by_a_second_click_and_cleared_by_a_right_click() {
    use serde_json::json;

    // View squares of the first view with their absolute targets, and one of the second.
    let (detour, detour_at) = (Pos { x: 6, y: 3 }, [1, 123, -2]);
    let (plain, plain_at) = (Pos { x: 6, y: 2 }, [1, 122, -2]);
    let (walled, walled_at) = (Pos { x: 2, y: 2 }, [-3, 122, -2]);
    let (later, later_at) = (Pos { x: 6, y: 3 }, [-3, 120, -2]);
    let found = |steps: &[[i32; 3]]| json!({"status":"Route","steps":steps});
    let short = found(&[[0, 122, -2], plain_at]);
    let routes = [
        // One step down the stairs and one outside the view.
        found(&[[0, 123, -2], [0, 123, -3], [0, 90, -2], detour_at]),
        json!({"status":"Rejected","detail":"Nobody gets there.","code":"no_route"}),
        json!({"status":"Route","steps":[[-3, 122]]}),
        short.clone(),
        short.clone(),
        short,
        found(&[later_at]),
    ];
    let dir = crate::common::scratch("exp-preview");
    let mut h = open_below(&dir, Some(&routes));
    let start = at(&h);
    // The model wakes the client once for each answer and each cleared preview.
    let (wake, woken) = std::sync::mpsc::channel();
    let wake = move || {
        let _ = wake.send(());
    };
    h.state_mut().model.set_waker(std::sync::Arc::new(wake));
    let route_after_wake = |h: &mut H| {
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        h.run_steps(3);
        h.state().model.route()
    };
    let click = |h: &mut H, at: Pos| {
        click_square(h, at);
        route_after_wake(h)
    };

    assert_eq!(click(&mut h, detour), [Pos { x: 5, y: 3 }, detour]);
    // Neither a refusal nor a broken answer leaves something to confirm.
    for said in ["Nobody gets there.", "invalid route"] {
        assert!(click(&mut h, walled).is_empty());
        h.get_by_label(said);
    }
    let short = [Pos { x: 5, y: 2 }, plain];
    assert_eq!(click(&mut h, plain), short);
    h.get_by_label("Map").click_secondary();
    h.step();
    assert!(route_after_wake(&mut h).is_empty());
    assert!(h.query_by_label("Map actions").is_none());
    assert_eq!(click(&mut h, plain), short);
    assert_eq!(at(&h), start, "no preview moves the player");

    // The stand-in refuses the first walk, and the next preview gives way to a key.
    assert!(click(&mut h, plain).is_empty());
    h.get_by_label("No way through.");
    assert_eq!(click(&mut h, plain), short);
    assert!(h.state_mut().model.press("l"));
    assert!(route_after_wake(&mut h).is_empty());
    assert_eq!(h.state().model.origin(), Pos { x: -9, y: 117 });
    assert_eq!(click(&mut h, later), [later]);
    assert!(click(&mut h, later).is_empty());

    let ask = |target: [i32; 3]| json!({"op":"Route","target":target});
    let travel = |target: [i32; 3]| json!({"kind":"Travel","target":target});
    let sent = recorded(&dir);
    // A question is compared whole, since it carries nothing but its target.
    let requests: Vec<_> = sent
        .iter()
        .map(|r| r.get("action").unwrap_or(r).clone())
        .collect();
    assert_eq!(
        requests,
        [
            ask(detour_at),
            ask(walled_at),
            ask(walled_at),
            ask(plain_at),
            ask(plain_at),
            travel(plain_at),
            ask(plain_at),
            json!({"kind":"Move","delta":[1,0,0]}),
            ask(later_at),
            travel(later_at),
        ]
    );
    let revisions = sent.iter().filter_map(|r| r.get("expect_revision"));
    assert_eq!(revisions.collect::<Vec<_>>(), [7, 7, 8]);
}
