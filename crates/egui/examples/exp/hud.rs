//! The BN labels sidebar. Native wide panels use 44 terminal columns and narrow ones 32.
//! Data and actions are supplied by Desktop. The only local map is a thumbnail of the current view.
use super::{ExpGameModel, Frame};
use bn_client_egui::{
    GameModel, Rgb,
    app::{GameLayout, SidebarClick},
    colors::ColorMap,
    protocol::PanelKind,
};
use eframe::egui::{self, Align2, Color32 as Color, FontId, Rect, Sense, Ui, pos2, vec2};
use std::path::Path;

const COL: f32 = 8.;
const ROW: f32 = 16.;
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
fn line(ui: &mut Ui, runs: &[(usize, Color, &str)], click: bool) -> bool {
    let (r, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), ROW),
        if click {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let mut label = String::new();
    if click && response.hovered() {
        ui.painter()
            .rect_filled(r, 0., ui.visuals().selection.bg_fill);
    }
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
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            if click {
                egui::WidgetType::Button
            } else {
                egui::WidgetType::Label
            },
            true,
            &label,
        )
    });
    response.clicked()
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
            line(ui, &runs, false);
        }
    };
    let skip = if hide_limbs {
        if wide { 2 } else { 3 }
    } else {
        0
    };
    for row in &rows[skip..] {
        fields(row, if wide { 15 } else { 16 });
    }
    for key in ["place", "xyz", "date", "time"] {
        fields(&[key], 0);
    }
    if wide {
        fields(&["weight", "water"], 22);
        fields(&["rest", "thirst"], 22);
        fields(&["meals", "hunger"], 22);
    } else {
        for key in ["weight", "water", "rest", "thirst", "hunger"] {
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
            let x = 1 + i * if wide { 15 } else { 16 };
            runs.push((x, GRAY, name.as_str()));
            runs.push((x + 6, colors.text("info"), npc));
            runs.push((x + 10, colors.text("notice"), monster));
        }
        line(ui, &runs, false);
    }
    if let (Some(n), Some(m)) = (
        frame.readouts.get("residents"),
        frame.readouts.get("creatures"),
    ) {
        line(
            ui,
            &[
                (1, CYAN, &n.value),
                (6, GRAY, &n.label),
                (17, Color::YELLOW, &m.value),
                (22, GRAY, &m.label),
            ],
            false,
        );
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

fn sidebar(ui: &mut Ui, model: &ExpGameModel) -> SidebarClick {
    let f = &model.scene.frame;
    let wide = ui.available_width() >= 44. * COL - 1.;
    let colors = Palette::get(ui);
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    let mut click = SidebarClick::None;
    let labels = &f.labels;
    if line(
        ui,
        &[
            (1, GREEN, &labels["settings_key"]),
            (9, Color::WHITE, &labels["settings_hint"]),
        ],
        true,
    ) {
        click = SidebarClick::Settings;
    }
    let opts = options(ui.ctx());
    let compact = ui.available_height() < 35. * ROW || opts.hide_minimap;
    let status_height = (ui.available_height() - 10. * ROW).max(ROW * 3.);
    egui::ScrollArea::vertical()
        .id_salt("player-status")
        .max_height(status_height)
        .auto_shrink([false, true])
        .show(ui, |ui| status(ui, f, &colors, wide));
    if line(
        ui,
        &[
            (1, GREEN, &labels["actions_key"]),
            (9, Color::WHITE, &labels["actions_hint"]),
        ],
        true,
    ) {
        click = SidebarClick::Actions;
    }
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
    click
}

fn panel(ui: &mut Ui, model: &mut ExpGameModel, kind: PanelKind) {
    ui.spacing_mut().item_spacing = vec2(0., 2.);
    ui.separator();
    let f = &model.scene.frame;
    if kind == PanelKind::Character {
        for [label, value] in &f.character {
            let col = if ui.available_width() < 255. { 16 } else { 20 };
            line(ui, &[(0, GRAY, label), (col, Color::WHITE, value)], false);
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
                    false,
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
                    &item.name,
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
                        format!("{verb} {}", item.name),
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
                    false,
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
