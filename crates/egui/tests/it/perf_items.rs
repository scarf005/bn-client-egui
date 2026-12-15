//! Exercise real sidebar widgets and the accessibility tree, without a renderer or a server.
use bn_client_egui::{App, Cell, FakeModel, GameModel, Pos, markup, protocol::ItemList};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use std::time::Instant;

struct Stacks {
    items: Vec<String>,
    styled: std::cell::Cell<usize>,
    visited: std::cell::Cell<usize>,
    dropped: Option<String>,
}

impl GameModel for Stacks {
    fn size(&self) -> Pos {
        Pos { x: 256, y: 256 }
    }
    fn player(&self) -> Pos {
        Pos { x: 128, y: 128 }
    }
    fn cell(&self, _: Pos) -> Cell {
        self.visited.set(self.visited.get() + 1);
        Cell {
            glyph: '.',
            ..Default::default()
        }
    }
    fn item_lists(&self) -> Vec<ItemList> {
        FakeModel::default().item_lists()
    }
    fn inventory(&self) -> &[String] {
        &self.items
    }
    fn inventory_ids(&self) -> Vec<String> {
        self.items.clone()
    }
    fn item_ids(
        &self,
        list: bn_client_egui::protocol::ItemListId,
        rows: std::ops::Range<usize>,
    ) -> Vec<String> {
        assert!(rows.len() <= 128, "offscreen IDs requested");
        match list {
            bn_client_egui::protocol::ItemListId::Inventory => self.items[rows].to_vec(),
            bn_client_egui::protocol::ItemListId::Ground => vec![],
        }
    }
    fn ground(&self) -> &[String] {
        &[]
    }
    fn ground_ids(&self) -> Vec<String> {
        vec![]
    }
    fn pick_up(&mut self, _: &str) {
        unreachable!()
    }
    fn drop_item(&mut self, id: &str) {
        self.dropped = Some(id.into());
    }
    fn messages(&self) -> &[String] {
        &[]
    }
    fn say(&mut self, _: String) {}
    fn styled(&self, text: &str) -> Vec<markup::Run> {
        self.styled.set(self.styled.get() + 1);
        markup::runs(text, self.colors())
    }
}

fn inventory(count: usize) -> Harness<'static, App<Stacks>> {
    let model = Stacks {
        items: (0..count).map(|i| format!("Stack {i}")).collect(),
        styled: 0.into(),
        visited: 0.into(),
        dropped: None,
    };
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440.0, 960.0))
        .build_ui_state(|ui, app: &mut App<Stacks>| app.show(ui), App::new(model));
    h.run_steps(5);
    h
}

#[test]
#[ignore = "release benchmark: run with --ignored --nocapture --test-threads=1"]
fn sidebar_frame_cost() {
    for count in [1_000, 10_000, 100_000, 1_000_000] {
        let mut h = inventory(count);
        assert!(h.query_by_label("Drop Stack 0").is_some());
        h.state().model.styled.set(0);
        let mut samples = Vec::new();
        for _ in 0..100 {
            let t = Instant::now();
            h.run_steps(1);
            samples.push(t.elapsed().as_micros());
        }
        samples.sort_unstable();
        eprintln!(
            "rows={count} p50_us={} p95_us={} p99_us={} styled/frame={}",
            samples[49],
            samples[94],
            samples[98],
            h.state().model.styled.get() / 100
        );
    }
}

#[test]
fn only_visible_rows_are_styled_and_scrolled_buttons_keep_their_item_ids() {
    let mut h = inventory(100_000);
    h.state().model.styled.set(0);
    h.run_steps(1);
    assert!((1..64).contains(&h.state().model.styled.get()));
    assert!(h.query_by_label("Drop Stack 99999").is_none());
    let first = h.get_by_label("Drop Stack 0").rect();
    h.hover_at(first.center());
    h.run_steps(2);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -4_000_000.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(10);
    assert!(h.query_by_label("Drop Stack 0").is_none());
    h.get_by_label("Drop Stack 99999").click();
    h.run_steps(3);
    assert_eq!(h.state().model.dropped.as_deref(), Some("Stack 99999"));
}

#[test]
fn oversized_flat_maps_fetch_only_the_visible_window_and_margin() {
    let mut h = inventory(1);
    h.state().model.visited.set(0);
    h.run_steps(1);
    let visited = h.state().model.visited.get();
    // Even the full 1440 by 960 viewport plus glyph overhang is below 6000
    // squares at 16 points. The other 59000 squares must not be cloned.
    assert!((1..6000).contains(&visited), "fetched {visited} cells");
}
