use crate::common::{fixture, session};
use bn_client_egui::app::CELL;
use bn_client_egui::transport::ScriptHandle;
use bn_client_egui::{App, EngineModel, GameModel};
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};

type H<'a> = Harness<'a, App<EngineModel>>;

fn open_palette(h: &mut H) {
    h.event(egui::Event::Key {
        key: egui::Key::P,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    });
    h.run_steps(3);
}

fn harness<'a>() -> (H<'a>, ScriptHandle) {
    let (t, h) = session();
    let t = (0..6).fold(t, |t, _| {
        t.on("bn.command.submit", vec![fixture("submit_result")])
    });
    // A manual clock: the settle delay never elapses on a loaded machine.
    let clock = bn_client_core::Clock::manual();
    let model = EngineModel::new(Box::new(t)).with_clock(clock.clone());
    let harness = Harness::builder()
        .with_size(egui::vec2(1100.0, 800.0))
        .build_ui_state(
            |ui, app: &mut App<EngineModel>| app.show(ui),
            App::new(model).with_clock(clock),
        );
    (harness, h)
}

fn submits(h: &ScriptHandle) -> Vec<Value> {
    h.sent()
        .into_iter()
        .filter(|m| m["method"] == "bn.command.submit")
        .map(|m| m["params"]["operation"].clone())
        .collect()
}

/// An `interaction.changed` event at `sequence` carrying these actions.
/// The session's map, which stays at the bottom of the stack as the engine keeps it.
fn show(sequence: u32, actions: Value) -> Value {
    let map = fixture("subscribe_result")["result"]["interaction"]["stack"].clone();
    json!({"jsonrpc":"2.0","method":"bn.events","params":{"epoch":"e7f3","events":[{
        "sequence": sequence.to_string(), "revision": (sequence - 9).to_string(),
        "type": "interaction.changed",
        "changes": {"interaction": {
            "boundary_id": format!("b:{sequence}"),
            "readiness": {"phase":"playing","game_ready":true,
                "accepts_interaction_commands":true,"accepts_registered_actions":true},
            "actions": actions,
            "stack": map}}}]}})
}

#[test]
fn greater_than_runs_the_level_action_the_engine_binds_to_it() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(show(
        41,
        json!([{"id":"LEVEL_DOWN","name":"Descend Stairs","keys":[">"]},
               {"id":"LEVEL_UP","name":"Ascend Stairs","keys":["<"]}]),
    ));
    h.run_steps(3);
    h.event(egui::Event::Text(">".into()));
    h.run_steps(2);
    assert_eq!(
        submits(&script),
        [json!({"kind":"action","action_id":"LEVEL_DOWN"})]
    );
}

#[test]
fn actions_the_engine_gives_no_key_are_not_listed() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(show(
        41,
        json!([{"id":"pickup","name":"Pick up","keys":["g"]},
               {"id":"COORDINATE","name":"COORDINATE","keys":[]}]),
    ));
    h.run_steps(3);
    open_palette(&mut h);
    h.get_by_label("Pick up (g)");
    assert!(h.query_by_label("COORDINATE").is_none());
}

#[test]
fn a_palette_click_during_a_command_at_the_map_is_sent_at_once_for_the_engine_to_queue() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(on_map(
        show(
            41,
            json!([{"id":"UP","name":"Move up","keys":["k"]},
                   {"id":"LEVEL_UP","name":"Ascend Stairs","keys":["<"]}]),
        ),
        &["UP", "LEVEL_UP"],
    ));
    h.run_steps(3);
    h.event(egui::Event::Text("k".into()));
    h.run_steps(1);
    open_palette(&mut h);
    h.get_by_label("Ascend Stairs (<)").click();
    h.run_steps(2);
    assert_eq!(
        submits(&script),
        ["UP", "LEVEL_UP"].map(|id| json!({"kind":"invoke","affordance_id":id}))
    );
}

#[test]
fn a_palette_click_during_a_command_elsewhere_is_not_kept_for_later() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(show(
        41,
        json!([{"id":"UP","name":"Move up","keys":["k"]},
               {"id":"LEVEL_UP","name":"Ascend Stairs","keys":["<"]}]),
    ));
    h.run_steps(3);
    h.event(egui::Event::Text("k".into()));
    h.run_steps(1);
    open_palette(&mut h);
    h.get_by_label("Ascend Stairs (<)").click();
    h.run_steps(2);
    script.push(json!({"jsonrpc":"2.0","method":"bn.command","params":{
        "epoch":"e7f3","command_id":"c:5","stage":"completed"}}));
    h.run_steps(4);
    assert_eq!(submits(&script).len(), 1, "the click met a busy engine");
}

fn view_event(sequence: u32, min_x: i32, max_x: i32) -> Value {
    json!({"jsonrpc":"2.0","method":"bn.events","params":{"epoch":"e7f3","events":[{
        "sequence": sequence.to_string(), "revision": (sequence - 9).to_string(),
        "type": "cells.seen", "changes": { "view": {
            "min": {"dim":"","x":min_x,"y":-8,"z":0}, "max": {"dim":"","x":max_x,"y":16,"z":0}}}}]}})
}

#[test]
fn the_cursor_stays_on_its_map_square_when_the_view_scrolls() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(view_event(41, -16, 23));
    h.run_steps(3);
    let origin = h.state().map_squares().unwrap().min;
    h.hover_at(origin + egui::vec2(10.5 * CELL, 5.5 * CELL));
    h.run_steps(3);
    let description = |h: &H| {
        h.get_by_label("Map")
            .accesskit_node()
            .description()
            .unwrap_or_default()
            .to_string()
    };
    // Absolute: the square keeps its name while the window scrolls under the cursor.
    let at = h.state().model.origin();
    let named = format!("Cursor ({}, {})", 10 + at.x, 5 + at.y);
    assert!(description(&h).contains(&named), "{}", description(&h));
    script.push(view_event(42, -13, 26));
    h.run_steps(3);
    assert!(description(&h).contains(&named), "{}", description(&h));
}

#[test]
fn control_function_and_shift_tab_keys_run_the_engines_actions_and_a_digit_may_be_numpad() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(show(
        41,
        json!([{"id":"save","name":"Save","keys":["CTRL+S"]},
               {"id":"help","name":"Help","keys":["F1"]},
               {"id":"back","name":"Back","keys":["BACKTAB"]},
               {"id":"pause","name":"Pause","keys":[".","NUMPAD_5"]}]),
    ));
    h.run_steps(3);
    let finish = |h: &mut H, script: &ScriptHandle, n: u32| {
        script.push(json!({"jsonrpc":"2.0","method":"bn.command","params":{
            "epoch":"e7f3","command_id":"c:5","stage":"completed"}}));
        script.push(show(
            n,
            json!([
            {"id":"save","name":"Save","keys":["CTRL+S"]},
            {"id":"help","name":"Help","keys":["F1"]},
            {"id":"back","name":"Back","keys":["BACKTAB"]},
            {"id":"pause","name":"Pause","keys":[".","NUMPAD_5"]}]),
        ));
        h.run_steps(3);
    };
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::S);
    h.run_steps(2);
    finish(&mut h, &script, 42);
    h.key_press(egui::Key::F1);
    h.run_steps(2);
    finish(&mut h, &script, 43);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    h.run_steps(2);
    finish(&mut h, &script, 44);
    h.event(egui::Event::Text("5".into()));
    h.run_steps(2);
    assert_eq!(
        submits(&script),
        ["save", "help", "back", "pause"].map(|id| json!({"kind":"action","action_id":id}))
    );
}

/// `event` with the map as its stack, offering these registered actions as screen-scoped affordances.
fn on_map(mut event: Value, ids: &[&str]) -> Value {
    let affordances = ids
        .iter()
        .map(|id| json!({"id": id, "label": id, "keys": [], "enabled": true, "expect": "screen"}));
    event["params"]["events"][0]["changes"]["interaction"]["stack"] = json!([
        {"screen_id": "screen:map:e7f3", "role": "map", "root": null,
            "affordances": affordances.collect::<Vec<_>>()}]);
    event
}

/// The map and a popup over it, as the engine publishes them.
fn popup_over_map(sequence: u32) -> Value {
    let mut event = show(sequence, json!([]));
    event["params"]["events"][0]["changes"]["interaction"]["stack"] = json!([
        {"screen_id": "screen:map:e7f3", "role": "map", "root": null, "affordances": []},
        {"screen_id": "screen:5", "role": "dialog",
            "root": {"id": "text:message", "kind": "text", "markup": "Welcome."},
            "affordances": [{"id": "bn:any_key", "label": "Press any key", "keys": [],
                "enabled": true, "role": "any_key", "expect": "screen"}]}]);
    event
}

/// The map and a popup over it that its cancel affordance `QUIT` closes on `keys`.
fn cancel_popup_over_map(sequence: u32, message: &str, keys: &[&str]) -> Value {
    let mut event = show(sequence, json!([]));
    event["params"]["events"][0]["changes"]["interaction"]["stack"] = json!([
        {"screen_id": "screen:map:e7f3", "role": "map", "root": null, "affordances": []},
        {"screen_id": "screen:5", "role": "dialog",
            "root": {"id": "text:message", "kind": "text", "markup": message},
            "affordances": [{"id": "QUIT", "label": "Cancel popup", "keys": keys,
                "enabled": true, "role": "cancel", "expect": "screen"}]}]);
    event
}

#[test]
fn every_space_of_a_burst_at_a_popup_is_aimed_at_that_popup() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(popup_over_map(41));
    h.run_steps(3);
    for _ in 0..3 {
        h.event(egui::Event::Text(" ".into()));
    }
    h.run_steps(2);
    let sent = script
        .sent()
        .into_iter()
        .filter(|m| m["method"] == "bn.command.submit")
        .map(|m| m["params"].clone())
        .collect::<Vec<_>>();
    assert!(sent.len() >= 2, "{sent:?}");
    for command in &sent {
        assert_eq!(command["expect"], json!({"screen_id": "screen:5"}));
        assert_eq!(command["operation"]["affordance_id"], "bn:any_key");
    }
}

#[test]
fn the_status_line_gives_absolute_coordinates_that_do_not_change_when_the_view_scrolls() {
    let (mut h, script) = harness();
    h.run_steps(5);
    h.get_by_label_contains("Player at (3, 4).");
    // The engine's window moves while the avatar stays where it is.
    script.push(view_event(41, -16, 23));
    h.run_steps(4);
    h.get_by_label_contains("Player at (3, 4).");
}

#[test]
fn the_cell_tooltip_does_not_hang_over_a_dialog() {
    let (mut h, script) = harness();
    h.run_steps(5);
    // The avatar's own square is tin_can in the fixture, as is a ground row; the tooltip is one more.
    let me = h.state().model.player();
    let over = h.state().map_squares().unwrap().min
        + egui::vec2(me.x as f32 + 0.5, me.y as f32 + 0.5) * CELL;
    let named = |h: &H| h.query_all_by_label("tin_can").count();
    let rows = named(&h);
    h.hover_at(over);
    h.run_steps(3);
    assert_eq!(named(&h), rows + 1, "the tooltip shows without a dialog");
    // The session's own map stays under the popup: without its item lists the ground row would go too.
    let mut popup = popup_over_map(41);
    popup["params"]["events"][0]["changes"]["interaction"]["stack"][0] =
        fixture("subscribe_result")["result"]["interaction"]["stack"][0].clone();
    script.push(popup);
    h.run_steps(4);
    h.hover_at(over + egui::vec2(1.0, 1.0));
    h.run_steps(3);
    assert_eq!(named(&h), rows, "no tooltip over a dialog");
}

#[test]
fn the_interrupt_button_appearing_does_not_move_the_map_or_the_sidebar() {
    let (mut h, _script) = harness();
    // The real theme: its button padding is what made the bar one pixel taller.
    bn_client_egui::kit::tokens::apply(&h.ctx);
    h.run_steps(5);
    let top = |h: &H| {
        (
            h.get_by_label("Map").rect().min.y,
            h.get_by_label("Ground").rect().min.y,
        )
    };
    let idle = top(&h);
    assert!(h.query_by_label("Interrupt").is_none());
    h.event(egui::Event::Text("k".into()));
    h.run_steps(3);
    h.state()
        .clock()
        .advance(std::time::Duration::from_millis(200));
    h.run_steps(3);
    assert!(
        h.query_by_label("Interrupt").is_some(),
        "a command is running"
    );
    assert_eq!(top(&h), idle);
}

#[test]
fn a_popup_that_ignored_a_key_still_takes_the_next_one() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(cancel_popup_over_map(41, "Welcome.", &["x", "y"]));
    h.run_steps(3);
    // The first key is sent but the engine keeps the popup open; the next key must still be sent.
    h.event(egui::Event::Text("x".into()));
    h.run_steps(3);
    script.push(json!({"jsonrpc":"2.0","method":"bn.command","params":{
        "epoch":"e7f3","command_id":"c:5","stage":"completed"}}));
    h.run_steps(3);
    h.event(egui::Event::Text("y".into()));
    h.run_steps(3);
    assert_eq!(submits(&script).len(), 2, "{:?}", submits(&script));
}

#[test]
fn space_closes_a_popup_while_the_focus_is_still_on_the_map() {
    let (mut h, script) = harness();
    h.run_steps(3);
    h.get_by_label("Map").focus();
    h.run_steps(2);
    script.push(cancel_popup_over_map(
        41,
        "Close the door with c.",
        &["ESC", "SPACE"],
    ));
    // A frame without the popup's controls in focus: the map still has it.
    h.event(egui::Event::Text(" ".into()));
    h.run_steps(3);
    assert!(!submits(&script).is_empty(), "Space reaches the engine");
}

#[test]
fn an_arrow_key_with_nothing_focused_leaves_the_top_bar_alone() {
    let (mut h, _script) = harness();
    h.run_steps(3);
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(3);
    assert!(
        !h.get_by_label("Actions").accesskit_node().is_focused(),
        "arrows walk; they do not move the toolkit focus"
    );
    assert!(h.get_by_label("Map").accesskit_node().is_focused());
}

#[test]
fn options_is_in_the_action_palette_and_opens_from_the_map_through_its_affordance() {
    let (mut h, script) = harness();
    h.run_steps(3);
    script.push(on_map(
        show(
            41,
            json!([{"id":"open_options","name":"Options","keys":[]}]),
        ),
        &["open_options"],
    ));
    h.run_steps(3);
    open_palette(&mut h);
    h.get_by_label("Search actions").focus();
    h.run_steps(2);
    h.get_by_label("Search actions").type_text("option");
    h.run_steps(2);
    h.get_by_label("Options").click();
    h.run_steps(3);
    assert_eq!(
        submits(&script),
        [json!({"kind":"invoke","affordance_id":"open_options"})]
    );
}
