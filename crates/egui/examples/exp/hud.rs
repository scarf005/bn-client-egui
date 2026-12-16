//! The BN labels sidebar. Native wide panels use 44 terminal columns and narrow ones 32.
//! Data and actions are supplied by Desktop. The only local map is a thumbnail of the current view.
use super::{ExpGameModel, Frame};
use bn_client_egui::{GameModel, Rgb, app::GameLayout, colors::ColorMap, protocol::PanelKind};
use eframe::egui::{self, Align2, Color32 as Color, FontId, Rect, Sense, Ui, pos2, vec2};
use std::path::Path;

const COL: f32 = 8.;
const ROW: f32 = 16.;
/// Columns from one field of a row to the next. The narrow step leaves room for both fields
/// beside a scroll bar when half of a small window holds only 30 columns.
const WIDE_STEP: usize = 15;
const NARROW_STEP: usize = 14;
const MONO: FontId = FontId::monospace(16.);
const GRAY: Color = Color::from_gray(150);
const GREEN: Color = Color::from_rgb(0, 255, 0);
const CYAN: Color = Color::from_rgb(0, 240, 255);
const BORDER: Color = Color::from_rgb(139, 58, 98);

#[derive(Default, Clone, Copy)]
struct Options {
    narrow: bool,
    hide_limbs: bool,
    hide_compass: bool,
    hide_minimap: bool,
    newest_first: bool,
}

fn options(ctx: &egui::Context) -> Options {
    ctx.data(|d| d.get_temp(egui::Id::new("sidebar-options")))
        .unwrap_or_default()
}

fn settings(ui: &mut Ui, model: &ExpGameModel) {
    let labels = &model.scene.frame.labels;
    let mut opts = options(ui.ctx());
    ui.strong(&labels["sidebar_heading"]);
    ui.checkbox(&mut opts.narrow, &labels["narrow"]);
    for (name, hide) in [
        ("limbs", &mut opts.hide_limbs),
        ("compass", &mut opts.hide_compass),
        ("minimap", &mut opts.hide_minimap),
    ] {
        let mut on = !*hide;
        ui.checkbox(&mut on, &labels[name]);
        *hide = !on;
    }
    ui.checkbox(&mut opts.newest_first, &labels["newest"]);
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new("sidebar-options"), opts));
}

pub(super) fn layout() -> GameLayout<ExpGameModel> {
    GameLayout {
        width: |ctx, w| {
            if !options(ctx).narrow && w >= 960. {
                44. * COL
            } else {
                (32. * COL).min(w * 0.5)
            }
        },
        settings,
        sidebar,
        panel,
    }
}

pub(super) fn configure(ctx: &egui::Context, root: Option<&Path>) {
    ctx.all_styles_mut(|s| {
        s.visuals.panel_fill = Color::BLACK;
        s.visuals.window_fill = Color::BLACK;
        s.visuals.window_stroke = egui::Stroke::new(1., BORDER);
        s.visuals.selection.bg_fill = Color::from_rgb(10, 10, 220);
        s.spacing.window_margin = egui::Margin::same(8);
        s.text_styles.insert(egui::TextStyle::Heading, MONO);
    });
    if let Some(root) = root {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("bn-palette"), ColorMap::load(root)));
    }
}

struct Palette(Option<ColorMap>);
impl Palette {
    fn get(ui: &Ui) -> Self {
        Self(ui.data(|d| d.get_temp(egui::Id::new("bn-palette"))))
    }
    fn text(&self, level: &str) -> Color {
        let (idx, color) = match level {
            "good" => (10, GREEN),
            "notice" => (11, Color::YELLOW),
            "bad" => (9, Color::from_rgb(255, 150, 150)),
            "info" => (14, CYAN),
            "muted" => (7, GRAY),
            _ => (15, Color::WHITE),
        };
        self.0.as_ref().map_or(color, |map| {
            let Rgb(r, g, b) = map.index(idx);
            Color::from_rgb(r, g, b)
        })
    }
}

/// One accessible line. Every text run is clipped to its own cells so even a very
/// large value cannot move or cover the next column.
fn line(ui: &mut Ui, runs: &[(usize, Color, &str)]) {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let mut label = String::new();
    for (i, &(column, color, text)) in runs.iter().enumerate() {
        if text.is_empty() {
            continue;
        }
        let mut clip = r;
        clip.min.x += COL * column as f32;
        if let Some((next, ..)) = runs.get(i + 1) {
            clip.max.x = clip.max.x.min(r.left() + *next as f32 * COL);
        }
        if clip.width() > 0. {
            ui.painter().with_clip_rect(clip).text(
                clip.left_center(),
                Align2::LEFT_CENTER,
                text,
                MONO,
                color,
            );
        }
        if !label.is_empty() {
            label.push(' ');
        }
        label.push_str(text);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label));
}

/// One accessible field of the character panel. The value starts at the panel's column, or as far left of
/// it as it needs to end inside the panel, and moves below a label it would meet. Only a text wider than
/// the whole panel wraps.
fn field(ui: &mut Ui, [label, value]: &[String; 2]) {
    let width = ui.available_width();
    let column = COL * if width < 255. { 16. } else { 20. };
    let layout = |text: &str, color| {
        let width = width.max(COL);
        ui.painter().layout(text.to_owned(), MONO, color, width)
    };
    let (name, text) = (layout(label, GRAY), layout(value, Color::WHITE));
    let x = column.min(width - text.size().x).max(0.);
    let beside = value.is_empty() || x >= name.size().x + COL || label.is_empty();
    let y = if beside { 0. } else { name.size().y };
    // A line of the font may be taller than its row, where it is centred.
    let excess = name.size().y / name.rows.len() as f32 - ROW;
    let height = name.size().y.max(y + text.size().y) - excess;
    let (r, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let at = r.min - vec2(0., excess / 2.);
    ui.painter().galley(at, name, GRAY);
    ui.painter().galley(at + vec2(x, y), text, Color::WHITE);
    let texts = [label.as_str(), value]
        .into_iter()
        .filter(|t| !t.is_empty());
    let text = texts.collect::<Vec<_>>().join(" ");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &text));
}

fn status(ui: &mut Ui, frame: &Frame, colors: &Palette, wide: bool) {
    let rows: &[&[&str]] = if wide {
        &[
            &["arm_l", "head", "arm_r"],
            &["leg_l", "torso", "leg_r"],
            &["stamina", "speed", "move"],
            &["str", "dex", "power"],
            &["int", "per"],
        ]
    } else {
        &[
            &["arm_l", "arm_r"],
            &["leg_l", "leg_r"],
            &["head", "torso"],
            &["stamina", "move"],
            &["speed", "power"],
            &["str", "dex"],
            &["int", "per"],
        ]
    };
    let hide_limbs = options(ui.ctx()).hide_limbs;
    let mut fields = |keys: &[&str], offset: usize| {
        let mut labels = Vec::new();
        let mut runs = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            if let Some(f) = frame.readouts.get(*key) {
                let x = 1 + i * offset;
                let places = f.label.len().max(5);
                labels.push((x, format!("{:<places$}:", f.label), places, f));
            }
        }
        for (x, text, places, f) in &labels {
            runs.push((*x, colors.text("muted"), text.as_str()));
            runs.push((x + places + 2, colors.text(&f.state), f.value.as_str()));
        }
        if !runs.is_empty() {
            line(ui, &runs);
        }
    };
    let skip = if hide_limbs {
        if wide { 2 } else { 3 }
    } else {
        0
    };
    for row in &rows[skip..] {
        fields(row, if wide { WIDE_STEP } else { NARROW_STEP });
    }
    // The danger comes first, where a small window shows it without scrolling.
    for key in ["danger", "place", "xyz", "date", "time"] {
        fields(&[key], 0);
    }
    if wide {
        fields(&["weight", "water"], 22);
        fields(&["rest", "thirst"], 22);
        fields(&["meals", "hunger"], 22);
    } else {
        for key in ["weight", "water", "rest", "thirst", "meals", "hunger"] {
            fields(&[key], 0);
        }
    }
}

fn compass(ui: &mut Ui, frame: &Frame, colors: &Palette, wide: bool) {
    let columns = if wide { 3 } else { 2 };
    // Leave the centre of the 3 x 3 compass empty for the player.
    let mut directions = frame.bearings.iter().map(Some).collect::<Vec<_>>();
    if wide && directions.len() == 8 {
        directions.insert(4, None);
    }
    for group in directions.chunks(columns) {
        let mut runs = Vec::new();
        for (i, entry) in group.iter().enumerate() {
            let Some([name, npc, monster]) = entry else {
                continue;
            };
            let x = 1 + i * if wide { WIDE_STEP } else { NARROW_STEP };
            runs.push((x, GRAY, name.as_str()));
            runs.push((x + 6, colors.text("info"), npc));
            runs.push((x + 10, colors.text("notice"), monster));
        }
        line(ui, &runs);
    }
    if let (Some(n), Some(m)) = (
        frame.readouts.get("residents"),
        frame.readouts.get("creatures"),
    ) {
        let x = if wide { 17 } else { 1 };
        let runs = [
            (1, CYAN, n.value.as_str()),
            (6, GRAY, n.label.as_str()),
            (x, Color::YELLOW, m.value.as_str()),
            (x + 5, GRAY, m.label.as_str()),
        ];
        if wide {
            line(ui, &runs);
        } else {
            // Side by side the counts need all 30 columns of a half-width sidebar.
            // The second line is the sixth of the rows `sidebar` keeps for the narrow compass.
            line(ui, &runs[..2]);
            line(ui, &runs[2..]);
        }
    }
}

fn thumbnail(ui: &mut Ui, model: &ExpGameModel, side: f32) {
    let scene = &model.scene;
    let size = scene.size;
    let at = model.player();
    let key = egui::Id::new("local-map");
    let scale = ((side / size.x.max(size.y) as f32).floor() as usize).max(1);
    let version = (scene.frame.epoch, scene.frame.revision, scale);
    type Cached = ((u64, u64, usize), egui::TextureHandle);
    let tex = if let Some((_, handle)) = ui
        .data(|d| d.get_temp::<Cached>(key))
        .filter(|(v, _)| *v == version)
    {
        handle
    } else {
        // A whole number of physical samples per square keeps the map crisp even on
        // backends that force bilinear sampling. Only rebuild at a new revision or scale.
        let w = size.x as usize * scale;
        let h = size.y as usize * scale;
        let mut image = egui::ColorImage::filled([w, h], Color::BLACK);
        for (i, cell) in scene.cells.iter().enumerate() {
            let x = i % size.x as usize * scale;
            let y = i / size.x as usize * scale;
            let Rgb(r, g, b) = cell.color;
            let c = Color::from_rgb(r, g, b);
            let tint = if cell.layers.iter().any(|l| l.creature) {
                c
            } else {
                c.gamma_multiply(0.65)
            };
            for row in y..y + scale {
                let start = row * w + x;
                image.pixels[start..start + scale].fill(tint);
            }
        }
        let handle = ui
            .ctx()
            .load_texture("local-map", image, egui::TextureOptions::NEAREST);
        ui.data_mut(|d| d.insert_temp(key, (version, handle.clone())));
        handle
    };
    let (room, _) = ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::hover());
    let zoom = (side / size.x.max(size.y) as f32).floor().max(1.);
    let rect = Rect::from_center_size(room.center(), vec2(size.x as f32, size.y as f32) * zoom);
    let p = ui.painter().with_clip_rect(room);
    p.image(
        tex.id(),
        rect,
        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
        Color::WHITE,
    );
    let center = rect.min + vec2(at.x as f32 + 0.5, at.y as f32 + 0.5) * zoom;
    p.circle_filled(center, 4., Color::BLACK);
    p.circle_filled(center, 2.5, Color::WHITE);
}

fn sidebar(ui: &mut Ui, model: &ExpGameModel) {
    let f = &model.scene.frame;
    let wide = ui.available_width() >= 44. * COL - 1.;
    let colors = Palette::get(ui);
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    if !wide {
        // Beside its scroll bar a half-width sidebar keeps 29 whole columns.
        ui.spacing_mut().scroll.bar_inner_margin = 2.;
    }
    let opts = options(ui.ctx());
    let compact = ui.available_height() < 35. * ROW || opts.hide_minimap;
    let status_height = (ui.available_height() - 10. * ROW).max(ROW * 3.);
    egui::ScrollArea::vertical()
        .id_salt("player-status")
        .max_height(status_height)
        .auto_shrink([false, true])
        .show(ui, |ui| status(ui, f, &colors, wide));
    let side = if compact {
        0.
    } else {
        (ui.available_height() * 0.4)
            .min(252.)
            .min(ui.available_width())
    };
    let bottom = if opts.hide_compass {
        0.
    } else if wide {
        5.
    } else {
        6.
    };
    let logs = ((ui.available_height() - side) / ROW - bottom)
        .floor()
        .max(1.)
        * ROW;
    egui::ScrollArea::vertical()
        .id_salt(("game-history", opts.newest_first))
        .stick_to_bottom(!opts.newest_first)
        .auto_shrink([false, false])
        .max_height(logs)
        .show(ui, |ui| {
            let mut lines = f
                .history
                .iter()
                .map(|[level, text]| (level.as_str(), text))
                .chain(model.log.iter().map(|text| ("bad", text)))
                .map(|(level, text)| {
                    let color = if level == "normal" {
                        GRAY
                    } else {
                        colors.text(level)
                    };
                    ui.painter().layout(
                        text.clone(),
                        FontId::monospace(15.),
                        color,
                        (ui.available_width() - 2. * COL).max(COL),
                    )
                })
                .collect::<Vec<_>>();
            if opts.newest_first {
                lines.reverse();
            } else {
                let used: f32 = lines.iter().map(|g| g.size().y).sum();
                ui.add_space((logs - used - ROW).max(0.));
            }
            for galley in lines {
                let (rect, res) = ui.allocate_exact_size(
                    vec2(ui.available_width(), galley.size().y),
                    Sense::hover(),
                );
                res.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, galley.text())
                });
                ui.painter().galley(rect.min + vec2(COL, 0.), galley, GRAY);
            }
        });
    if !opts.hide_compass {
        compass(ui, f, &colors, wide);
    }
    if side > 0. {
        thumbnail(
            ui,
            model,
            ui.available_height().max(0.).min(ui.available_width()),
        );
    }
}

fn panel(ui: &mut Ui, model: &mut ExpGameModel, kind: PanelKind) {
    ui.spacing_mut().item_spacing = vec2(0., 2.);
    ui.separator();
    let f = &model.scene.frame;
    if kind == PanelKind::Character {
        for entry in &f.character {
            field(ui, entry);
        }
        return;
    }
    let mut transfer = None;
    let right = (ui.available_width() / COL).floor() as usize;
    for (section, action) in [
        ("ground", Some("take")),
        ("carried", Some("drop")),
        ("worn", None),
    ] {
        let entries =
            f.viewport
                .inventory
                .iter()
                .flat_map(|i| &i.items)
                .filter(|g| match section {
                    "ground" => g.can_take,
                    "carried" => g.ground.is_none() && !g.item.worn,
                    _ => g.ground.is_none() && g.item.worn,
                });
        for (i, gear) in entries.enumerate() {
            if i == 0 {
                line(
                    ui,
                    &[
                        (0, CYAN, &f.labels[section]),
                        (right.saturating_sub(7), GRAY, &f.labels["mass"]),
                    ],
                );
            }
            let item = &gear.item;
            let mass = format!("{} g", item.mass_g);
            let width = right.saturating_sub(8);
            if let Some(action) = action {
                let verb = &f.labels[action];
                let (rect, res) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                let painter = ui.painter().with_clip_rect(rect);
                if res.hovered() || res.has_focus() {
                    painter.rect_filled(rect, 0., ui.visuals().selection.bg_fill);
                }
                let x = rect.left() + COL * (width.saturating_sub(8)) as f32;
                let mut name = rect;
                name.max.x = x;
                painter.with_clip_rect(name).text(
                    rect.left_center(),
                    Align2::LEFT_CENTER,
                    gear.row_name(),
                    MONO,
                    Color::WHITE,
                );
                painter.text(
                    pos2(x, rect.center().y),
                    Align2::LEFT_CENTER,
                    verb,
                    MONO,
                    GREEN,
                );
                painter.text(rect.right_center(), Align2::RIGHT_CENTER, mass, MONO, GRAY);
                res.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        format!("{verb} {}", gear.row_name()),
                    )
                });
                if res.clicked() {
                    transfer = Some((gear.can_take, item.id.clone()));
                }
            } else {
                line(
                    ui,
                    &[
                        (0, Color::WHITE, &item.name),
                        (right.saturating_sub(mass.len()), GRAY, &mass),
                    ],
                );
            }
        }
    }
    match transfer {
        Some((true, id)) => model.pick_up(&id),
        Some((false, id)) => model.drop_item(&id),
        None => (),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::tests::{labelled, scene, stocked},
        *,
    };
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::{Value, json};
    use std::sync::{Arc, mpsc};

    /// The views of a half-width, a 32-column and a 44-column sidebar, with the sidebar's width.
    const HALF: ([f32; 2], f32) = ([480., 320.], 240.);
    const NARROW: ([f32; 2], f32) = ([640., 320.], 256.);
    const WIDE: ([f32; 2], f32) = ([1280., 880.], 352.);

    type App = bn_client_egui::App<ExpGameModel>;

    /// The readouts of a session, by key: label, value and state as the server words them.
    fn readouts() -> Value {
        let fields = [
            ("arm_l", "L ARM", "|||||", "good"),
            ("arm_r", "R ARM", "|||||", "good"),
            ("leg_l", "L LEG", "|||||", "good"),
            ("leg_r", "R LEG", "|||||", "good"),
            ("head", "HEAD", "|||||", "good"),
            ("torso", "TORSO", "|||||", "good"),
            ("stamina", "Stam", "|||||", "good"),
            ("move", "Move", "100(W)", "normal"),
            ("speed", "Speed", "105", "normal"),
            ("power", "Power", "719 kJ", "info"),
            ("str", "Str", "8", "normal"),
            ("dex", "Dex", "9", "normal"),
            ("int", "Int", "10", "normal"),
            ("per", "Per", "11", "normal"),
            ("place", "Place", "cabin_strange_roof", "normal"),
            ("xyz", "X,Y,Z", "13, 13, 0", "normal"),
            ("date", "Date", "Day 1", "normal"),
            ("time", "Time", "00:00:00", "normal"),
            ("weight", "Wgt", "0.00/45.0 kg", "normal"),
            ("water", "Water", "1500 mL", "info"),
            ("rest", "Rest", "Tired", "notice"),
            ("thirst", "Thirst", "Hydrated", "good"),
            ("meals", "Food", "12", "normal"),
            ("hunger", "Hunger", "Sated", "good"),
            ("residents", "Residents", "3072", "info"),
            ("creatures", "Creatures", "768", "notice"),
        ];
        fields
            .into_iter()
            .map(|(key, label, value, state)| {
                let field = json!({"label":label,"value":value,"state":state});
                (key.to_owned(), field)
            })
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    fn model(readouts: &Value) -> ExpGameModel {
        let bearings = ["NW", "North", "NE", "West", "East", "SW", "South", "SE"]
            .map(|name| [name, "12@", "34d"]);
        let extra = json!({
            "readouts":readouts,"history":[["normal", "A message."]],"bearings":bearings
        });
        ExpGameModel {
            scene: Arc::new(scene(extra, None)),
            tx: mpsc::sync_channel(1).0,
            rx: mpsc::channel().1,
            wake: Arc::new(|| {}),
            busy: false,
            stopped: false,
            log: Vec::new(),
            pending: Default::default(),
            preview_route: false,
            preview: None,
            asked: None,
            menu: Vec::new(),
        }
    }

    /// The sidebar of `model` at the right edge of a view, as the app places it.
    fn show((size, width): ([f32; 2], f32), readouts: &Value) -> Harness<'static> {
        let model = model(readouts);
        let mut configured = false;
        let mut h = Harness::builder().with_size(size).build_ui(move |ui| {
            if !std::mem::replace(&mut configured, true) {
                super::super::configure(ui.ctx(), None);
            }
            let layout = layout();
            assert_eq!(
                (layout.width)(ui.ctx(), ui.ctx().content_rect().width()),
                width
            );
            let rect = ui.ctx().content_rect();
            let rect = rect.with_min_x(rect.right() - width);
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(rect));
            inner.set_clip_rect(rect);
            (layout.sidebar)(&mut inner, &model);
        });
        h.run_steps(3);
        h
    }

    /// A text: its first cell in the sidebar, its bounds and the bounds it is clipped to.
    struct Run {
        text: String,
        column: f32,
        rect: Rect,
        /// The bounds of its glyphs alone: a line is taller than its row.
        ink: Rect,
        clip: Rect,
    }

    impl Run {
        fn cut(&self) -> bool {
            self.rect.left() < self.clip.left() || self.rect.right() > self.clip.right()
        }
    }

    fn runs<S>(h: &Harness<S>, (size, width): ([f32; 2], f32)) -> Vec<Run> {
        let shapes = &h.output().shapes;
        shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => {
                    let rect = Rect::from_min_size(t.pos, t.galley.size());
                    Some(Run {
                        text: t.galley.text().to_owned(),
                        column: (rect.left() - (size[0] - width)) / COL,
                        rect,
                        ink: t.visual_bounding_rect(),
                        clip: s.clip_rect,
                    })
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn ordinary_values_fit_their_columns() {
        for view in [HALF, NARROW, WIDE] {
            let mut readouts = readouts();
            if view != WIDE {
                readouts["power"]["value"] = json!("1000 kJ");
            }
            let h = show(view, &readouts);
            let runs = runs(&h, view);
            let cut: Vec<_> = runs.iter().filter(|r| r.cut()).map(|r| &r.text).collect();
            assert!(cut.is_empty(), "{view:?} cuts {cut:?}");
            for (key, field) in readouts.as_object().unwrap() {
                let value = field["value"].as_str().unwrap();
                assert!(runs.iter().any(|r| r.text == value), "{view:?} lacks {key}");
            }
            let gauges = runs.iter().filter(|r| r.text == "|||||").count();
            assert_eq!(gauges, 7, "{view:?}");
            // What lies below the scrolling status is in sight as a whole.
            for text in [
                "A message.",
                "NW",
                "SE",
                "3072",
                "Residents",
                "768",
                "Creatures",
            ] {
                let run = runs.iter().find(|r| r.text == text).unwrap();
                // A font's line may be taller than its row.
                let seen = run.clip.intersect(run.rect).height();
                assert!(seen >= ROW, "{view:?} shows {seen} points of {text}");
            }
            assert!(view.1 * 2. <= view.0[0], "{view:?} leaves too little map");
        }
    }

    #[test]
    fn a_danger_is_in_sight_above_the_position() {
        let mut threatened = readouts();
        let value = "zombie  65/80 HP";
        threatened["danger"] = json!({"label":"Threat","value":value,"state":"bad"});
        for view in [HALF, NARROW, WIDE] {
            let h = show(view, &threatened);
            h.get_by_label(&format!("Threat: {value}"));
            let runs_now = runs(&h, view);
            let find = |runs: &[Run], text: &str| {
                let run = runs.iter().find(|r| r.text == text).unwrap();
                (run.rect.top(), run.cut(), run.clip.intersect(run.rect))
            };
            let (top, cut, seen) = find(&runs_now, value);
            assert!(!cut && seen.height() >= ROW, "{view:?} shows {seen:?}");
            let (place, ..) = find(&runs_now, "cabin_strange_roof");
            assert_eq!(place, top + ROW, "{view:?}");
            // Without a danger its row is not kept free.
            let calm = show(view, &readouts());
            assert_eq!(find(&runs(&calm, view), "cabin_strange_roof").0, top);
        }
    }

    #[test]
    fn narrow_lines_are_read_as_one_text() {
        let h = show(HALF, &readouts());
        for text in [
            "L ARM: ||||| R ARM: |||||",
            "Speed: 105 Power: 719 kJ",
            "Food : 12",
            "3072 Residents",
            "768 Creatures",
        ] {
            h.get_by_label(text);
        }
    }

    #[test]
    fn wide_fields_keep_their_columns() {
        let h = show(WIDE, &readouts());
        let runs = runs(&h, WIDE);
        for (text, column) in [
            ("L ARM:", 1.),
            ("HEAD :", 16.),
            ("R ARM:", 31.),
            ("719 kJ", 38.),
            ("Water:", 23.),
            ("12", 8.),
            ("North", 16.),
            ("NE", 31.),
            ("3072", 1.),
            ("Residents", 6.),
            ("768", 17.),
            ("Creatures", 22.),
        ] {
            let run = runs.iter().find(|r| r.text == text).unwrap();
            assert_eq!(run.column, column, "{text}");
        }
    }

    #[test]
    fn long_values_never_reach_another_column() {
        let long = "9".repeat(60);
        let mut readouts = readouts();
        for key in ["speed", "power", "residents", "creatures"] {
            readouts[key]["value"] = json!(long);
        }
        for view in [HALF, NARROW, WIDE] {
            let h = show(view, &readouts);
            let runs = runs(&h, view);
            assert_eq!(runs.iter().filter(|r| r.text == long).count(), 4);
            for (i, run) in runs.iter().enumerate().filter(|(_, r)| r.text == long) {
                assert!(run.clip.right() <= view.0[0], "{view:?}");
                // The run after it on the same line, if there is one.
                if let Some(next) = runs[i + 1..].first()
                    && next.rect.center().y == run.rect.center().y
                {
                    assert!(run.clip.right() <= next.rect.left(), "{view:?}");
                }
            }
        }
    }

    #[test]
    fn pickup_rows_show_their_labels_and_take_by_id() {
        let mut model = model(&json!({}));
        model.scene = Arc::new(scene(stocked(&labelled()), None));
        let (tx, requests) = mpsc::sync_channel(1);
        model.tx = tx;
        let mut h = Harness::builder()
            .with_size(WIDE.0)
            .build_ui(move |ui| panel(ui, &mut model, PanelKind::Inventory));
        h.run_steps(3);

        // Four rows within reach, then the carried and the worn one.
        let mut names = runs(&h, WIDE);
        names.retain(|r| r.text.ends_with("Rock") || r.text == "unused");
        let names: Vec<_> = names.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            names,
            ["[NE] Rock", "[S] Rock", "Rock", "Rock", "Rock", "Rock"]
        );
        h.get_by_label("take [NE] Rock");
        assert_eq!(h.get_all_by_label("take Rock").count(), 2);
        h.get_by_label("drop Rock");

        h.get_by_label("take [S] Rock").click();
        h.run_steps(3);
        let (request, _) = requests.try_recv().unwrap();
        assert_eq!(request["action"], json!({"kind":"TakeItem","id":"stone-2"}));
    }

    /// The sheet of a session: label and value as the server words them.
    const SHEET: [[&str; 2]; 12] = [
        ["Strength", "8"],
        ["Speed", "100"],
        ["Stamina", "10000/10000"],
        ["Carried mass", "0 g"],
        ["Position", "8, 6, 0"],
        ["Elapsed time", "3600 s"],
        ["Morale", "+9"],
        ["Air", "10.0 °C"],
        ["Torso", "36.8 °C"],
        ["Wet parts", "6"],
        ["Food energy", "72784 kJ"],
        ["Water", "1500 mL"],
    ];

    /// The texts of `fields` in the character window the app opens for its key, labels and values in
    /// turn. Every one has to be whole, inside the window and clear of the others.
    fn sheet(view: ([f32; 2], f32), fields: &[[&str; 2]]) -> (Harness<'static, App>, Vec<Run>) {
        let mut model = model(&json!({}));
        let frame = &mut Arc::get_mut(&mut model.scene).unwrap().frame;
        frame.character = fields.iter().map(|f| f.map(str::to_owned)).collect();
        let binding = json!([{"id":"player_data","name":"Character","keys":["@"],"action":null}]);
        frame.bindings = serde_json::from_value(binding).unwrap();
        let mut configured = false;
        let mut h = Harness::builder().with_size(view.0).build_ui_state(
            move |ui, app: &mut App| {
                if !std::mem::replace(&mut configured, true) {
                    super::super::configure(ui.ctx(), None);
                }
                app.show(ui);
            },
            super::super::app(model),
        );
        h.run_steps(3);
        h.event(egui::Event::Text("@".into()));
        h.run_steps(5);

        let texts: Vec<_> = fields.iter().flatten().filter(|t| !t.is_empty()).collect();
        let mut runs = runs(&h, view);
        runs.retain(|r| texts.iter().any(|t| **t == r.text));
        let drawn: Vec<_> = runs.iter().map(|r| &r.text).collect();
        assert_eq!(drawn, texts, "{view:?}");
        let cut: Vec<_> = runs.iter().filter(|r| r.cut()).map(|r| &r.text).collect();
        assert!(cut.is_empty(), "{view:?} cuts {cut:?}");
        for (i, a) in runs.iter().enumerate() {
            for b in &runs[i + 1..] {
                let covered = a.ink.intersect(b.ink).is_positive();
                assert!(
                    !covered,
                    "{view:?}: {} {:?} covers {} {:?}",
                    a.text, a.ink, b.text, b.ink
                );
            }
        }
        (h, runs)
    }

    #[test]
    fn character_values_are_whole_in_every_window() {
        for view in [([640., 840.], 256.), HALF, WIDE] {
            let (h, _) = sheet(view, &SHEET);
            for [label, value] in SHEET {
                h.get_by_label(&format!("{label} {value}"));
            }
        }
    }

    #[test]
    fn wide_character_values_share_a_column() {
        let (_h, runs) = sheet(WIDE, &SHEET);
        for (i, field) in runs.chunks(2).enumerate() {
            let offset = |r: &Run| r.rect.min - runs[0].rect.min;
            let top = i as f32 * (ROW + 2.);
            assert_eq!(offset(&field[0]), vec2(0., top), "{}", field[0].text);
            assert_eq!(offset(&field[1]), vec2(20. * COL, top), "{}", field[1].text);
        }
    }

    #[test]
    fn arbitrary_character_fields_never_overlap() {
        let long = "9".repeat(60);
        let fields = [
            [long.as_str(), "8"],
            ["Air", &long],
            [&long, &long],
            [
                "A label of many words, longer than its column",
                "and a value of as many words",
            ],
            ["이동 속도", "아주 빠르게 움직이고 있습니다"],
            ["Lines", "one\ntwo"],
            ["Empty", ""],
            ["", "unlabelled"],
            ["Last", "+9"],
        ];
        for view in [HALF, NARROW, WIDE] {
            let (h, _) = sheet(view, &fields);
            h.get_by_label(&format!("Air {long}"));
            h.get_by_label("Empty");
            h.get_by_label("unlabelled");
        }
    }
}
