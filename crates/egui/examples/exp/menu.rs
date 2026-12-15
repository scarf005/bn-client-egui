//! The main menu. A descriptor supplies every word and entry; picking an entry starts its server on a
//! worker thread and the game then takes over the same window.
#[path = "maps.rs"]
mod maps;
use crate::model::{ExpGameModel, GameFiles, ServerCommand};
use bn_client_egui::{App, colors::ColorMap, kit::tokens};
use eframe::egui::{
    self, Align2, Color32 as Color, Event, FontId, Key, Rect, Sense, Ui, ViewportCommand, vec2,
};
pub use maps::Tools;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};

const COL: f32 = 8.;
const LINE: f32 = 16.;
const MONO: FontId = FontId::monospace(16.);
const WIDTH: f32 = 72. * COL;
/// Room above and below the text of a row.
const PAD: f32 = 6.;
/// The marker column, as in BN's own menus.
const INDENT: f32 = 3. * COL;

#[derive(Deserialize)]
pub struct Descriptor {
    title: String,
    subtitle: String,
    entries: Vec<Entry>,
    maps: Option<maps::Words>,
    quit: String,
    help: String,
}

#[derive(Clone, Deserialize)]
struct Entry {
    id: String,
    label: String,
    detail: String,
    scenario: PathBuf,
    state: Option<PathBuf>,
}

impl Descriptor {
    pub fn load(path: &Path) -> io::Result<Self> {
        std::fs::read(path)
            .and_then(|bytes| Self::parse(&bytes))
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
    }

    fn parse(bytes: &[u8]) -> io::Result<Self> {
        let menu: Self = serde_json::from_slice(bytes)?;
        let mut ids = BTreeSet::new();
        if let Some(entry) = menu.entries.iter().find(|e| !ids.insert(&e.id)) {
            return Err(io::Error::other(format!("duplicate entry {}", entry.id)));
        }
        if menu.entries.is_empty() {
            return Err(io::Error::other("no entries"));
        }
        Ok(menu)
    }
}

pub struct Setup {
    pub descriptor: Descriptor,
    pub server: ServerCommand,
    pub bn_root: Option<PathBuf>,
    /// For the `maps` of the descriptor. The picker needs both.
    pub tools: Option<Tools>,
}

/// The entry whose server is starting.
struct Starting {
    index: usize,
    result: mpsc::Receiver<Result<ExpGameModel, String>>,
}

pub struct Menu {
    setup: Setup,
    maps: Option<maps::Picker>,
    /// An entry, the map picker if there is one, or the last row, which quits.
    selected: usize,
    /// The selection moved by keyboard, so its row takes the focus and scrolls into view.
    moved: bool,
    starting: Option<Starting>,
    error: Option<String>,
    game: Option<App<ExpGameModel>>,
    /// For every game this menu starts.
    preview_route: bool,
}

/// The error, with the first of the paths that does not exist if that may be its cause.
fn explain(error: &io::Error, paths: &[&Path]) -> String {
    let missing = paths
        .iter()
        .find(|path| error.kind() == io::ErrorKind::NotFound && !path.exists());
    match missing {
        Some(path) => format!("{}: {error}", path.display()),
        None => error.to_string(),
    }
}

/// Blocks until the server shows its first view. A failed server has exited by the time this returns,
/// so a retry never shares a save with it.
fn connect(server: &ServerCommand, entry: &Entry) -> Result<ExpGameModel, String> {
    ExpGameModel::load(GameFiles {
        server,
        scenario: &entry.scenario,
        state: entry.state.as_deref(),
    })
    .map_err(|e| explain(&e, &[&server.program, &entry.scenario]))
}

/// Takes the presses of these keys before any widget sees them. A held key repeats only as an arrow.
fn take_keys(ctx: &egui::Context, wanted: &[Key]) -> Vec<Key> {
    let mut keys = Vec::new();
    ctx.input_mut(|i| {
        i.events.retain(|event| match event {
            Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } if modifiers.is_none() && wanted.contains(key) => {
                if !repeat || matches!(key, Key::ArrowUp | Key::ArrowDown) {
                    keys.push(*key);
                }
                false
            }
            _ => true,
        });
    });
    keys
}

/// The column of a page, the gap between its parts and whether the window is short. Below 24 lines the
/// margin and the gap shrink, leaving the room to the list.
fn page(screen: Rect) -> (Rect, f32, bool) {
    let compact = screen.height() < 24. * LINE;
    let (margin, gap) = match compact {
        true => (COL, COL / 2.),
        false => (3. * COL, LINE),
    };
    let room = screen.shrink(margin);
    let width = room.width().min(WIDTH);
    let column = Rect::from_min_size(
        egui::pos2(room.center().x - width / 2., room.top()),
        vec2(width, room.height()),
    );
    (column, gap, compact)
}

fn spinner(ui: &Ui) -> &'static str {
    ui.ctx().request_repaint_after(Duration::from_millis(125));
    ["|", "/", "-", "\\"][(ui.input(|i| i.time) * 8.) as usize % 4]
}

struct Notice<'a> {
    error: &'a str,
    /// A longer error scrolls.
    height: f32,
}

fn notice(ui: &mut Ui, notice: Notice) {
    let color = tokens::readable(palette(ui).index(9), ui.visuals().panel_fill);
    egui::ScrollArea::vertical()
        .id_salt("exp-menu-error")
        .max_height(notice.height)
        .min_scrolled_height(0.)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let text = egui::RichText::new(notice.error).font(MONO);
            let label = ui.add(egui::Label::new(text.color(color)).wrap());
            ui.ctx().accesskit_node_builder(label.id, |b| {
                b.set_live(egui::accesskit::Live::Assertive);
            });
        });
}

impl Menu {
    pub fn new(mut setup: Setup) -> Self {
        let maps = setup.descriptor.maps.take().zip(setup.tools.take());
        let maps = maps.map(|(words, tools)| maps::Picker::new(words, tools));
        Self {
            setup,
            maps,
            selected: 0,
            moved: true,
            starting: None,
            error: None,
            game: None,
            preview_route: false,
        }
    }

    /// Whether a click in the games shows the route first instead of walking at once.
    pub fn with_route_preview(mut self, on: bool) -> Self {
        self.preview_route = on;
        self
    }

    /// The last row.
    fn quit(&self) -> usize {
        self.setup.descriptor.entries.len() + usize::from(self.maps.is_some())
    }

    /// The row whose worker runs. A worker that the map picker cancelled still counts until it ends.
    fn working(&self) -> Option<usize> {
        let maps = self.maps.as_ref().filter(|maps| maps.busy());
        let index = self.starting.as_ref().map(|s| s.index);
        index.or(maps.map(|_| self.setup.descriptor.entries.len()))
    }

    fn fail(&mut self, index: usize, error: &str) {
        let label = &self.setup.descriptor.entries[index].label;
        self.error = Some(format!("{label}: {error}"));
    }

    fn activate(&mut self, index: usize, ctx: &egui::Context) {
        if index == self.quit() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if self.working().is_some() {
            return;
        }
        let Some(entry) = self.setup.descriptor.entries.get(index) else {
            if let Some(maps) = &mut self.maps {
                self.error = None;
                maps.enter(ctx);
            }
            return;
        };
        self.error = None;
        let (entry, server, wake) = (entry.clone(), self.setup.server.clone(), ctx.clone());
        let (tx, result) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("exp-menu-start".into())
            .spawn(move || {
                // Without a menu to receive it the model drops here, which ends its server.
                let _ = tx.send(connect(&server, &entry));
                wake.request_repaint();
            });
        match worker {
            Ok(_) => self.starting = Some(Starting { index, result }),
            Err(e) => self.fail(index, &e.to_string()),
        }
    }

    /// Takes the result of a start, if it is there.
    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(model) = self.maps.as_mut().and_then(|maps| maps.poll(ctx)) {
            self.play(model, ctx);
        }
        let Some(Starting { index, result }) = &self.starting else {
            return;
        };
        let (index, result) = match result.try_recv() {
            Ok(result) => (*index, result),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(e) => (*index, Err(e.to_string())),
        };
        self.starting = None;
        match result {
            Ok(model) => self.play(model, ctx),
            Err(error) => self.fail(index, &error),
        }
    }

    fn play(&mut self, model: ExpGameModel, ctx: &egui::Context) {
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let model = model.with_route_preview(self.preview_route);
        self.game = Some(crate::game(model, self.setup.bn_root.as_deref()));
    }

    fn keys(&mut self, ctx: &egui::Context) {
        let wanted = [
            Key::ArrowUp,
            Key::ArrowDown,
            Key::Enter,
            Key::Space,
            Key::Escape,
        ];
        let quit = self.quit();
        for key in take_keys(ctx, &wanted) {
            // Keys after the one that opened the map picker are not for this page.
            if self.maps.as_ref().is_some_and(|maps| maps.open) {
                break;
            }
            match key {
                Key::ArrowUp => self.selected = self.selected.checked_sub(1).unwrap_or(quit),
                Key::ArrowDown => self.selected = (self.selected + 1) % (quit + 1),
                Key::Escape => self.activate(quit, ctx),
                _ => self.activate(self.selected, ctx),
            }
            self.moved = true;
        }
    }

    fn row_text(&self, index: usize) -> (&str, &str) {
        let menu = &self.setup.descriptor;
        match (menu.entries.get(index), &self.maps) {
            (Some(entry), _) => (&entry.label, &entry.detail),
            (None, Some(maps)) if index < self.quit() => (&maps.words.label, &maps.words.detail),
            _ => (&menu.quit, ""),
        }
    }

    /// The label and detail of a row, wrapped, with the height of the row.
    fn lay_row(&self, ui: &Ui, index: usize) -> (Vec<Arc<egui::Galley>>, f32) {
        let width = (ui.available_width() - INDENT - COL).max(COL);
        let (label, detail) = self.row_text(index);
        let lines: Vec<_> = [label, detail]
            .into_iter()
            .filter(|text| !text.is_empty())
            .map(|text| {
                ui.painter()
                    .layout(text.to_owned(), MONO, Color::PLACEHOLDER, width)
            })
            .collect();
        let height = lines.iter().map(|g| g.size().y).sum::<f32>() + 2. * PAD;
        (lines, height)
    }

    /// Draws a row and says whether it was clicked.
    fn row(&mut self, ui: &mut Ui, index: usize) -> bool {
        let (lines, height) = self.lay_row(ui, index);
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
        let id = match self.setup.descriptor.entries.get(index) {
            Some(entry) => egui::Id::new(("exp-menu-entry", &entry.id)),
            None if index < self.quit() => egui::Id::new("exp-menu-maps"),
            None => egui::Id::new("exp-menu-quit"),
        };
        let response = ui
            .interact(rect, id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        // A pointer at rest leaves the selection to the keyboard, also when the list scrolls under it.
        let pointed = response.hovered()
            && ui.input(|i| i.events.iter().any(|e| matches!(e, Event::PointerMoved(_))));
        if pointed || response.clicked() || response.gained_focus() {
            self.selected = index;
        }
        let selected = self.selected == index;
        if selected {
            let unfocused = ui.memory(|m| m.focused().is_none());
            if self.moved || unfocused {
                response.request_focus();
            }
            if self.moved {
                response.scroll_to_me(None);
                self.moved = false;
            }
            // The arrows and Escape are the menu's. Tab still walks the rows.
            let filter = egui::EventFilter {
                vertical_arrows: true,
                escape: true,
                ..Default::default()
            };
            ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        }

        let starting = self.working();
        let enabled = starting.is_none() || index == self.quit();
        let ground = match selected {
            true => ui.visuals().selection.bg_fill,
            false => ui.visuals().panel_fill,
        };
        let bright = enabled || starting == Some(index);
        let palette = palette(ui);
        let ink = |color: u8| tokens::readable(palette.index(color), ground);
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        painter.rect_filled(rect, 0., ground);
        let marker = if starting == Some(index) {
            spinner(ui)
        } else if selected {
            "»"
        } else {
            ""
        };
        let mut at = rect.min + vec2(INDENT, PAD);
        painter.text(
            at - vec2(2. * COL, 0.),
            Align2::LEFT_TOP,
            marker,
            MONO,
            ink(15),
        );
        for (line, color) in lines.into_iter().zip([15, 7]) {
            let next = line.size().y;
            painter.galley(at, line, ink(if bright { color } else { 8 }));
            at.y += next;
        }
        response.widget_info(|| {
            let (label, detail) = self.row_text(index);
            let text = format!("{label} {detail}");
            egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, selected, text.trim())
        });
        response.clicked()
    }

    fn show(&mut self, ui: &mut Ui) {
        self.keys(ui.ctx());
        let ground = ui.visuals().panel_fill;
        let screen = ui.max_rect();
        ui.painter().rect_filled(screen, 0., ground);
        let (column, gap, compact) = page(screen);
        let title_size = if compact { LINE } else { 2. * LINE };
        let width = column.width();
        let menu = &self.setup.descriptor;
        let palette = palette(ui);
        let ink = |color: u8| tokens::readable(palette.index(color), ground);
        let lay = |text: &str, color: u8| {
            ui.painter()
                .layout(text.to_owned(), MONO, ink(color), width)
        };
        let title_font = FontId::monospace(title_size);
        let title = ui
            .painter()
            .layout(menu.title.clone(), title_font, ink(14), width);
        let subtitle = lay(&menu.subtitle, 7);
        let help = lay(&menu.help, 7);
        let error_height = self.error.as_ref().map_or(0., |error| {
            let full = lay(error, 9).size().y;
            full.min(if compact { 2. } else { 6. } * LINE) + gap
        });
        let around = title.size().y + subtitle.size().y + help.size().y + error_height + 2. * gap;
        // The frame around the list is one pixel wide on each side.
        let list_room = (column.height() - around - 2.).max(4. * LINE);
        let rows = self.quit() + 1;

        ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let natural: f32 = (0..rows).map(|i| self.lay_row(ui, i).1).sum();
            ui.add_space(((list_room - natural) / 3.).max(0.));
            ui.add(egui::Label::new(title).selectable(false));
            ui.add(egui::Label::new(subtitle).selectable(false));
            ui.add_space(gap);
            let mut clicked = None;
            egui::Frame::new()
                .stroke(ui.visuals().window_stroke)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("exp-menu-list")
                        .max_height(list_room)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for index in 0..rows {
                                if self.row(ui, index) {
                                    clicked = Some(index);
                                }
                            }
                        });
                });
            ui.add_space(gap);
            if let Some(error) = &self.error {
                let height = error_height - gap;
                notice(ui, Notice { error, height });
                ui.add_space(gap);
            }
            ui.add(egui::Label::new(help).selectable(false));
            if let Some(index) = clicked {
                self.activate(index, ui.ctx());
            }
        });
    }
}

/// The game's palette, which the sidebar shares, or the built-in one without a BN checkout.
fn palette(ui: &Ui) -> ColorMap {
    ui.data(|d| d.get_temp(egui::Id::new("bn-palette")))
        .unwrap_or_default()
}

impl eframe::App for Menu {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.poll(ui.ctx());
        if let Some(game) = &mut self.game {
            game.ui(ui, frame);
        } else if let Some(maps) = self.maps.as_mut().filter(|maps| maps.open) {
            maps.show(ui);
            if !maps.open {
                // The row takes the focus back.
                self.moved = true;
                ui.ctx().request_repaint();
            }
        } else {
            self.show(ui);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::App as _;
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub(super) type H = Harness<'static, Menu>;

    pub(super) fn descriptor(ids: &[&str]) -> Vec<u8> {
        let entries: Vec<_> = ids
            .iter()
            .map(|id| {
                json!({"id":id,"label":format!("Label {id}"),"detail":format!("Detail {id}"),
                    "scenario":"/nonexistent/scenario.json","state":null})
            })
            .collect();
        json!({"title":"Title","subtitle":"Subtitle","entries":entries,"quit":"Leave","help":"Help"})
            .to_string()
            .into_bytes()
    }

    fn menu(server: &str) -> Menu {
        Menu::new(Setup {
            descriptor: Descriptor::parse(&descriptor(&["one", "two", "three"])).unwrap(),
            server: ServerCommand {
                program: server.into(),
                mods: Vec::new(),
            },
            bn_root: None,
            tools: None,
        })
    }

    pub(super) fn open(menu: Menu, size: [f32; 2]) -> H {
        let mut configured = false;
        let mut h = Harness::builder().with_size(size).build_ui_state(
            move |ui, menu: &mut Menu| {
                if !std::mem::replace(&mut configured, true) {
                    crate::model::configure(ui.ctx(), None);
                }
                menu.ui(ui, &mut eframe::Frame::_new_kittest());
            },
            menu,
        );
        h.run_steps(3);
        h
    }

    /// One key press in one frame, so the output of that frame can be read.
    pub(super) fn press(h: &mut H, key: Key) -> bool {
        h.key_down(key);
        h.step();
        let closed = h.output().viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::Close);
        h.key_up(key);
        h.step();
        closed
    }

    /// Blocks until the worker reports, then hands its result back for the menu to take in the next
    /// frame. Nothing to wait for if an earlier frame already took it.
    pub(super) fn settle(h: &mut H) {
        if let Some(Starting { index, result }) = h.state_mut().starting.take() {
            let report = result.recv_timeout(Duration::from_secs(60)).unwrap();
            let (tx, result) = mpsc::channel();
            assert!(tx.send(report).is_ok());
            h.state_mut().starting = Some(Starting { index, result });
        }
        h.run_steps(2);
        assert!(h.state().starting.is_none());
    }

    /// A new directory for each call, removed with its contents also when the test fails.
    pub(super) struct Scratch(pub(super) PathBuf);

    impl Scratch {
        pub(super) fn new() -> Self {
            static CALLS: AtomicU32 = AtomicU32::new(0);
            let call = CALLS.fetch_add(1, Ordering::Relaxed);
            let name = format!("exp-menu-{}-{call}", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn descriptor_follows_the_contract() {
        let menu = Descriptor::parse(
            br#"{"title":"T","subtitle":"S","quit":"Q","help":"H","entries":[
                {"id":"a","label":"A","detail":"D","scenario":"/a.json","state":null},
                {"id":"b","label":"B","detail":"D","scenario":"/a.json","state":"/b.state"}]}"#,
        )
        .unwrap();
        assert_eq!(menu.entries[0].state, None);
        assert_eq!(
            menu.entries[1].state.as_deref(),
            Some(Path::new("/b.state"))
        );
        assert!(Descriptor::parse(&descriptor(&["a", "a"])).is_err());
        assert!(Descriptor::parse(&descriptor(&[])).is_err());
        let missing = Path::new("/nonexistent/menu.json");
        let error = Descriptor::load(missing).err().unwrap().to_string();
        assert!(error.contains("/nonexistent/menu.json"), "{error}");
    }

    #[test]
    fn arrows_tab_and_pointer_share_one_selection() {
        let mut h = open(menu("/nonexistent/server"), [1440., 960.]);
        assert_eq!(h.state().selected, 0);
        press(&mut h, Key::ArrowDown);
        assert_eq!(h.state().selected, 1);
        assert!(h.get_by_label("Label two Detail two").is_focused());
        press(&mut h, Key::Tab);
        assert_eq!(h.state().selected, 2);
        press(&mut h, Key::ArrowDown);
        press(&mut h, Key::ArrowDown);
        assert_eq!(h.state().selected, 0, "wraps past the quit row");
        press(&mut h, Key::ArrowUp);
        assert_eq!(h.state().selected, 3);
        h.get_by_label("Label two Detail two").hover();
        h.run_steps(2);
        assert_eq!(h.state().selected, 1);
        press(&mut h, Key::ArrowDown);
        assert_eq!(h.state().selected, 2, "a resting pointer does not select");
        assert!(h.state().starting.is_none() && h.state().error.is_none());
    }

    #[test]
    fn escape_and_the_quit_row_close_the_window() {
        let mut h = open(menu("/nonexistent/server"), [1440., 960.]);
        assert!(!press(&mut h, Key::ArrowUp));
        assert!(press(&mut h, Key::Enter));
        assert!(press(&mut h, Key::Escape));
        assert!(h.state().starting.is_none());
    }

    #[test]
    fn failed_start_stays_visible_and_can_be_retried() {
        let mut h = open(menu("/nonexistent/server"), [1440., 960.]);
        h.get_by_label("Label two Detail two").click();
        h.run_steps(2);
        settle(&mut h);
        h.get_by_label_contains("Label two: /nonexistent/server");
        assert!(h.state().game.is_none());

        // `cat` is a real child that breaks the protocol: it echoes the Hello.
        h.state_mut().setup.server.program = "cat".into();
        press(&mut h, Key::Enter);
        settle(&mut h);
        h.get_by_label_contains(r#"Label two: {"op":"Hello"}"#);
        assert!(h.query_by_label_contains("/nonexistent/server").is_none());
    }

    #[test]
    fn one_server_starts_at_a_time() {
        let mut h = open(menu("/nonexistent/server"), [1440., 960.]);
        let (tx, result) = mpsc::channel();
        h.state_mut().starting = Some(Starting { index: 0, result });
        press(&mut h, Key::ArrowDown);
        press(&mut h, Key::Enter);
        h.get_by_label("Label three Detail three").click();
        h.run_steps(2);
        assert_eq!(h.state().starting.as_ref().unwrap().index, 0);
        assert!(press(&mut h, Key::Escape), "quitting works while starting");
        drop(tx);
        h.run_steps(2);
        assert!(h.state().starting.is_none());
        h.get_by_label_contains("Label one: ");
    }

    #[test]
    fn small_screens_keep_the_selection_error_and_help_in_view() {
        for size in [[240., 200.], [320., 240.], [480., 320.], [1440., 960.]] {
            let mut menu = menu("/nonexistent/server");
            menu.error = Some("An error long enough to wrap over several lines ".repeat(8));
            let mut h = open(menu, size);
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size.into());
            for label in ["Title", "Subtitle", "Help"] {
                let rect = h.get_by_label(label).rect();
                assert!(screen.contains_rect(rect), "{size:?} {label} {rect:?}");
            }
            let error = h.get_by_label_contains("An error").rect();
            assert!(screen.contains(error.min), "{size:?} {error:?}");
            for label in ["Label two", "Label three", "Leave", "Label one"] {
                press(&mut h, Key::ArrowDown);
                h.run_steps(2);
                let rect = h.get_by_label_contains(label).rect();
                let below = h.get_by_label("Subtitle").rect().bottom();
                assert!(
                    rect.top() >= below && rect.bottom() <= error.top(),
                    "{size:?} {label} {rect:?} between {below} and {}",
                    error.top()
                );
            }
        }
    }

    /// The whole start with a real server: a new save, then the same save again, without and with route previews.
    #[test]
    #[ignore = "needs EXP_SERVER and EXP_SCENARIO"]
    fn menu_opens_and_resumes_a_live_game() {
        let path = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let scratch = Scratch::new();
        for (preview, resumed) in [(false, false), (false, true), (true, false), (true, true)] {
            let state = scratch.0.join(format!("{preview}.state"));
            let before = resumed.then(|| std::fs::read(&state).unwrap());
            let mut menu = menu("").with_route_preview(preview);
            menu.setup.server.program = path("EXP_SERVER");
            let entry = &mut menu.setup.descriptor.entries[0];
            entry.state = Some(state.clone());
            if !resumed {
                entry.scenario = path("EXP_SCENARIO");
            }
            let mut h = open(menu, [1440., 960.]);
            assert_eq!(state.exists(), resumed, "nothing runs before a choice");
            press(&mut h, Key::Enter);
            settle(&mut h);
            assert_eq!(h.state().error, None);
            let game = h.state().game.as_ref().unwrap();
            assert_eq!(game.model.preview_route, preview);
            assert!(h.query_by_label("Leave").is_none());
            if let Some(before) = before {
                assert!(std::fs::read(&state).unwrap() == before, "the save changed");
            }
        }
    }
}
