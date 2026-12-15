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
