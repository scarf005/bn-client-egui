//! The map picker of the main menu. A trusted generator lists the maps that work with a seed and makes
//! the setup of the chosen one. One worker runs at a time, and Back ends it until the server creates a save.
use super::{COL, LINE, MONO, Notice, explain, notice, page, palette, spinner, take_keys};
use crate::model::{Connection, ExpGameModel, ServerCommand};
use bn_client_egui::kit::tokens;
use eframe::egui::{
    self, Align2, Button, Key, Label, Rect, Sense, TextEdit, Ui, pos2, scroll_area::ScrollArea,
    text::LayoutJob, vec2,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

#[derive(Deserialize)]
pub struct Words {
    pub label: String,
    pub detail: String,
    state: PathBuf,
    search: String,
    seed: String,
    refresh: String,
    loading: String,
    empty: String,
    invalid: String,
    occupied: String,
    play: String,
    back: String,
    help: String,
}

/// The map generator, the BN checkout it reads and the server that plays its maps. Only the command
/// line names them.
pub struct Tools {
    pub mapgen: PathBuf,
    pub root: PathBuf,
    pub server: ServerCommand,
}

/// The maps that work with one seed.
struct List {
    seed: u64,
    ids: Vec<String>,
}

enum Done {
    List(List),
    Game(Box<ExpGameModel>),
}

/// Shared with the worker. Either Back cancels it or it commits to a new save, whichever is first.
#[derive(Default)]
struct Gate {
    cancelled: bool,
    /// The server may have created the save, so the start runs to its end.
    committed: bool,
    /// The generator, until the worker waits for it.
    child: Option<Child>,
}

struct Job {
    /// The map that is starting, or none while the list loads.
    id: Option<String>,
    gate: Arc<Mutex<Gate>>,
    /// Tells the worker that the generator has exited or was killed.
    ended: mpsc::Sender<()>,
    result: mpsc::Receiver<Result<Done, String>>,
}

/// The worker's side of a job.
struct Worker {
    gate: Arc<Mutex<Gate>>,
    ended: mpsc::Receiver<()>,
    wake: egui::Context,
}

impl Job {
    /// Ends the worker and its generator. Returns false if it has committed.
    fn cancel(&self) -> bool {
        let mut gate = self.gate.lock().unwrap();
        if gate.committed {
            return false;
        }
        gate.cancelled = true;
        if let Some(child) = &mut gate.child {
            let _ = child.kill();
            let _ = self.ended.send(());
        }
        true
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub struct Picker {
    pub words: Words,
    tools: Tools,
    pub open: bool,
    filter: String,
    seed: String,
    list: Option<List>,
    /// Indices of the listed ids that match the filter.
    shown: Vec<usize>,
    /// Index into `shown`.
    selected: usize,
    job: Option<Job>,
    error: Option<String>,
    /// The filter takes the focus in the next frame.
    focus: bool,
    /// The selected row scrolls into view in the next frame.
    reveal: bool,
    /// A button has the focus, so Enter is its own.
    on_button: bool,
}

impl Worker {
    /// Runs the generator to its end and returns its output, or what it says about its failure.
    fn run(&self, mut command: Command) -> Result<Vec<u8>, String> {
        let (mut out, mut err) = {
            let mut gate = self.gate.lock().unwrap();
            if gate.cancelled {
                return Err("cancelled".into());
            }
            let mut child = command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| explain(&e, &[Path::new(command.get_program())]))?;
            let pipes = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
            gate.child = Some(child);
            pipes
        };
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        let read = std::thread::scope(|scope| {
            scope.spawn(|| err.read_to_end(&mut errors));
            out.read_to_end(&mut output)
        });
        // The streams may close long before the exit. The child stays in the gate, where Back can kill
        // it, until `Picker::poll` sees the exit. From then on the wait is short.
        self.wake.request_repaint();
        let _ = self.ended.recv();
        let child = self.gate.lock().unwrap().child.take();
        let status = child.unwrap().wait().map_err(|e| e.to_string())?;
        read.map_err(|e| e.to_string())?;
        if status.success() {
            return Ok(output);
        }
        let errors = String::from_utf8_lossy(&errors).trim().to_owned();
        Err(match errors.is_empty() {
            true => status.to_string(),
            false => errors,
        })
    }
}

struct Launch<'a> {
    server: &'a ServerCommand,
    state: &'a Path,
    /// Says that the save path is taken.
    occupied: &'a str,
    setup: Value,
    gate: &'a Mutex<Gate>,
}

/// Opens a new game. Only the server touches the save, and it refuses one that exists.
fn launch(start: Launch) -> Result<ExpGameModel, String> {
    ExpGameModel::open(Connection {
        server: start.server,
        state: Some(("--new-state", start.state)),
        setup: || {
            let mut gate = start.gate.lock().unwrap();
            if gate.cancelled {
                return Err(io::Error::other("cancelled"));
            }
            gate.committed = true;
            Ok(start.setup)
        },
    })
    .map_err(|e| {
        let error = explain(&e, &[&start.server.program]);
        match start.state.symlink_metadata() {
            Ok(_) => format!("{} {}: {error}", start.occupied, start.state.display()),
            Err(_) => error,
        }
    })
}

fn edit<'a>(text: &'a mut String, id: &str) -> TextEdit<'a> {
    TextEdit::singleline(text)
        .id(egui::Id::new(id))
        .font(MONO)
        .margin(vec2(COL / 2., COL / 2.))
}

impl Picker {
    pub fn new(words: Words, tools: Tools) -> Self {
        Self {
            words,
            tools,
            open: false,
            filter: String::new(),
            seed: "42".into(),
            list: None,
            shown: Vec::new(),
            selected: 0,
            job: None,
            error: None,
            focus: false,
            reveal: false,
            on_button: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// The map that is starting.
    fn starting(&self) -> Option<&String> {
        self.job.as_ref()?.id.as_ref()
    }

    pub fn enter(&mut self, ctx: &egui::Context) {
        self.open = true;
        self.focus = true;
        self.reveal = true;
        if self.current().is_none() {
            self.start(None, ctx);
        }
        ctx.request_repaint();
    }

    /// Returns to the main menu and ends a running worker. A committed one keeps the picker open.
    fn leave(&mut self) {
        if self.job.as_ref().is_none_or(Job::cancel) {
            self.open = false;
            self.error = None;
        }
    }

    /// The list, if it belongs to the seed in the field.
    fn current(&self) -> Option<&List> {
        let seed = self.seed.parse::<u64>().ok()?;
        self.list.as_ref().filter(|list| list.seed == seed)
    }

    fn selection(&self) -> Option<&String> {
        let list = self.current()?;
        self.shown.get(self.selected).map(|&i| &list.ids[i])
    }

    fn refilter(&mut self) {
        let wanted = self.filter.trim().to_lowercase();
        let ids = self.list.iter().flat_map(|list| &list.ids).enumerate();
        self.shown = ids
            .filter(|(_, id)| id.to_lowercase().contains(&wanted))
            .map(|(i, _)| i)
            .collect();
        self.selected = 0;
        self.reveal = true;
    }

    /// Starts the map with this id, or loads the list, with the seed in the field.
    fn start(&mut self, id: Option<String>, ctx: &egui::Context) {
        let Ok(seed) = self.seed.parse::<u64>() else {
            return;
        };
        if self.job.is_some() || !self.open {
            return;
        }
        self.error = None;
        let mut command = Command::new(&self.tools.mapgen);
        command.arg("--root").arg(&self.tools.root);
        match &id {
            Some(id) => command.arg("--id").arg(id),
            None => command.arg("--list"),
        };
        command.arg("--seed").arg(seed.to_string());
        let listing = id.is_none();
        if listing {
            self.list = None;
            self.refilter();
        }
        let (tx, result) = mpsc::channel();
        let (ended, exit) = mpsc::channel();
        let worker = Worker {
            gate: Default::default(),
            ended: exit,
            wake: ctx.clone(),
        };
        let job = Job {
            id,
            gate: worker.gate.clone(),
            ended,
            result,
        };
        let (occupied, wake) = (self.words.occupied.clone(), ctx.clone());
        let (server, state) = (self.tools.server.clone(), self.words.state.clone());
        let work = move || {
            let output = worker.run(command)?;
            if listing {
                let text = String::from_utf8(output).map_err(|e| e.to_string())?;
                let ids = text.lines().filter(|id| !id.is_empty());
                let ids = ids.map(str::to_owned).collect();
                return Ok(Done::List(List { seed, ids }));
            }
            let setup = serde_json::from_slice(&output).map_err(|e| e.to_string())?;
            let model = launch(Launch {
                server: &server,
                state: &state,
                occupied: &occupied,
                setup,
                gate: &worker.gate,
            })?;
            Ok(Done::Game(Box::new(model)))
        };
        let thread = std::thread::Builder::new()
            .name("exp-maps".into())
            .spawn(move || {
                let _ = tx.send(work());
                wake.request_repaint();
            });
        match thread {
            Ok(_) => self.job = Some(job),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Takes the result of the worker, if it is there, and returns the game to play.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<ExpGameModel> {
        let job = self.job.as_ref()?;
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                if let Some(child) = &mut job.gate.lock().unwrap().child {
                    match child.try_wait() {
                        // The spinner's pace, also while its row is out of view.
                        Ok(None) => ctx.request_repaint_after(Duration::from_millis(125)),
                        _ => drop(job.ended.send(())),
                    }
                }
                return None;
            }
            Err(e) => Err(e.to_string()),
        };
        let job = self.job.take()?;
        let cancelled = job.gate.lock().unwrap().cancelled;
        match result {
            Ok(Done::List(list)) => {
                self.list = Some(list);
                self.refilter();
            }
            Ok(Done::Game(model)) => return Some(*model),
            Err(_) if cancelled => {}
            Err(error) => self.error = Some(error),
        }
        None
    }

    fn press(&mut self, key: Key, ctx: &egui::Context) {
        let rows = self.current().map_or(0, |_| self.shown.len());
        match key {
            Key::Escape => self.leave(),
            Key::Enter => match self.selection().cloned() {
                None if self.current().is_some() => {}
                id => self.start(id, ctx),
            },
            _ if self.starting().is_some() || rows == 0 => {}
            _ => {
                let step = if key == Key::ArrowUp { rows - 1 } else { 1 };
                self.selected = (self.selected + step) % rows;
                self.reveal = true;
            }
        }
    }

    /// Draws the filter, the seed and the button that loads the list. Says whether that was clicked.
    fn fields(&mut self, ui: &mut Ui) -> bool {
        ui.horizontal(|ui| {
            let name = ui.label(&self.words.search);
            let filter = edit(&mut self.filter, "exp-maps-filter").desired_width(f32::INFINITY);
            let filter = ui.add(filter).labelled_by(name.id);
            // Text goes to the filter unless another field or button has the focus.
            let unfocused = ui.memory(|m| m.focused().is_none());
            if ui.is_enabled() && (self.focus || unfocused) {
                self.focus = false;
                filter.request_focus();
            }
            if filter.changed() {
                self.refilter();
            }
        });
        ui.horizontal(|ui| {
            let name = ui.label(&self.words.seed);
            // Room for the 20 digits of the largest seed and the cursor.
            let seed = edit(&mut self.seed, "exp-maps-seed").desired_width(21. * COL);
            if ui.add(seed).labelled_by(name.id).changed() {
                self.error = None;
            }
            let ready = self.job.is_none() && self.seed.parse::<u64>().is_ok();
            let refresh = ui.add_enabled(ready, Button::new(&self.words.refresh));
            self.track(&refresh);
            refresh.clicked()
        })
        .inner
    }

    /// Leaves Enter to a focused button, but keeps the arrows for the list.
    fn track(&mut self, button: &egui::Response) {
        self.on_button |= button.has_focus();
        let filter = egui::EventFilter {
            vertical_arrows: true,
            ..Default::default()
        };
        button
            .ctx
            .memory_mut(|m| m.set_focus_lock_filter(button.id, filter));
    }

    /// Draws the rows in view and returns the clicked one.
    fn rows(&mut self, ui: &mut Ui) -> Option<usize> {
        let height = ui.ctx().fonts_mut(|f| f.row_height(&MONO)) + COL / 2.;
        let reveal = std::mem::take(&mut self.reveal);
        let list = self.current()?;
        let starting = self.starting();
        let palette = palette(ui);
        let mut clicked = None;
        let area = ScrollArea::vertical()
            .id_salt("exp-maps-list")
            .auto_shrink(false);
        area.show_rows(ui, height, self.shown.len(), |ui, range| {
            let (left, width) = (ui.max_rect().left(), ui.available_width());
            let top = ui.max_rect().top() - range.start as f32 * height;
            let place = |index: usize| {
                Rect::from_min_size(pos2(left, top + index as f32 * height), vec2(width, height))
            };
            if reveal {
                let still = egui::style::ScrollAnimation::none();
                ui.scroll_to_rect_animation(place(self.selected), None, still);
            }
            for index in range {
                let id = &list.ids[self.shown[index]];
                let rect = place(index);
                // Rows are not tab stops. The arrows reach them from everywhere.
                let response = ui
                    .interact(rect, egui::Id::new(("exp-maps-row", id)), Sense::CLICK)
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let selected = index == self.selected;
                let ground = match selected {
                    true => ui.visuals().selection.bg_fill,
                    false => ui.visuals().panel_fill,
                };
                let bright = starting.is_none_or(|s| s == id);
                let ink = tokens::readable(palette.index(if bright { 15 } else { 8 }), ground);
                let painter = ui.painter();
                painter.rect_filled(rect, 0., ground);
                let marker = match selected {
                    true if starting == Some(id) => spinner(ui),
                    true => "»",
                    false => "",
                };
                let at = rect.min + vec2(COL, COL / 4.);
                painter.text(at, Align2::LEFT_TOP, marker, MONO, ink);
                let mut job = LayoutJob::simple_singleline(id.clone(), MONO, ink);
                job.wrap = egui::text::TextWrapping::truncate_at_width(width - 4. * COL);
                let text = painter.layout_job(job);
                let elided = text.elided;
                painter.galley(at + vec2(2. * COL, 0.), text, ink);
                response.widget_info(|| {
                    let enabled = self.job.is_none();
                    egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, selected, id)
                });
                if response.clicked() {
                    clicked = Some(index);
                }
                if elided {
                    response.on_hover_text(id);
                }
            }
        });
        clicked
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let mut wanted = vec![Key::ArrowUp, Key::ArrowDown, Key::Escape];
        if !std::mem::take(&mut self.on_button) {
            wanted.push(Key::Enter);
        }
        let keys = take_keys(ui.ctx(), &wanted);
        let ground = ui.visuals().panel_fill;
        let screen = ui.max_rect();
        ui.painter().rect_filled(screen, 0., ground);
        let (column, gap, compact) = page(screen);
        let palette = palette(ui);
        let ink = |color: u8| tokens::readable(palette.index(color), ground);
        let row = ui.ctx().fonts_mut(|f| f.row_height(&MONO));
        let field = row + COL;

        ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
            ui.style_mut().override_font_id = Some(MONO);
            let spacing = ui.spacing_mut();
            spacing.item_spacing = vec2(COL, gap);
            spacing.interact_size.y = field;
            spacing.button_padding = vec2(COL, 0.);
            let title = egui::RichText::new(&self.words.label).color(ink(14));
            ui.add(Label::new(title).selectable(false).truncate());
            if !compact {
                ui.add(Label::new(&self.words.detail).selectable(false));
            }
            let idle = self.starting().is_none();
            let refresh = ui.add_enabled_ui(idle, |ui| self.fields(ui)).inner;
            if refresh {
                self.start(None, ui.ctx());
            }
            // After the fields, which may have changed the list with text from the same frame.
            for key in keys {
                if self.open {
                    self.press(key, ui.ctx());
                }
            }

            let problem = match self.seed.parse::<u64>() {
                Ok(_) => self.error.as_deref(),
                Err(_) => Some(self.words.invalid.as_str()),
            };
            if let Some(error) = problem {
                let height = if compact { 2. } else { 6. } * LINE;
                notice(ui, Notice { error, height });
            }

            let help = ui
                .painter()
                .layout(self.words.help.clone(), MONO, ink(7), column.width());
            let below = gap + field + gap + help.size().y;
            // The frame around the list is one pixel wide on each side.
            let room = column.bottom() - ui.cursor().top() - below - 2.;
            let size = vec2(column.width() - 2., room.max(3. * row));
            let mut clicked = None;
            egui::Frame::new()
                .stroke(ui.visuals().window_stroke)
                .show(ui, |ui| {
                    ui.set_min_size(size);
                    ui.set_max_size(size);
                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                    if self.busy() && self.starting().is_none() {
                        let text = format!("{} {}", spinner(ui), self.words.loading);
                        ui.add(Label::new(text).selectable(false));
                    } else if self.current().is_some() && self.shown.is_empty() {
                        ui.add(Label::new(&self.words.empty).selectable(false));
                    } else {
                        clicked = self.rows(ui);
                    }
                });
            ui.horizontal(|ui| {
                let ready = self.job.is_none() && self.selection().is_some();
                let play = ui.add_enabled(ready, Button::new(&self.words.play));
                let committed = |job: &Job| job.gate.lock().unwrap().committed;
                let free = !self.job.as_ref().is_some_and(committed);
                let back = ui.add_enabled(free, Button::new(&self.words.back));
                self.track(&play);
                self.track(&back);
                if let Some(index) = clicked.filter(|_| self.job.is_none()) {
                    self.selected = index;
                }
                if back.clicked() {
                    self.leave();
                } else if (play.clicked() || clicked.is_some())
                    && let Some(id) = self.selection().cloned()
                {
                    self.start(Some(id), ui.ctx());
                }
            });
            ui.add(Label::new(help).selectable(false));
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::tests::{H, Scratch, descriptor, open, press, settle as settle_entry};
    use super::super::{Descriptor, GameFiles, Menu, Setup};
    use super::*;
    use eframe::egui::{Event, Id};
    use egui_kittest::kittest::Queryable;
    use serde_json::json;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };

    /// Lists `seed_N` and the ids in `ids`, makes a setup that names its arguments or prints `setup`.
    /// It logs its arguments in `calls`, hangs while `slow` exists, closes its streams first if `mute`
    /// does too, and fails while `fail` does.
    const MAPGEN: &str = r#"#!/bin/sh
dir=${0%/*}
printf '%s\n' "$*" >> "$dir/calls"
[ -e "$dir/mute" ] && exec >&- 2>&-
[ -e "$dir/slow" ] && exec sleep 60
[ -e "$dir/fail" ] && { echo "error: broken checkout" >&2; exit 1; }
if [ "$3" = --list ]; then
    echo "Rejected IDs: 3" >&2
    echo "seed_$5"
    cat "$dir/ids"
elif [ -e "$dir/setup" ]; then
    cat "$dir/setup"
else
    printf '{"session":"%s","seed":%s}\n' "$4" "$6"
fi
"#;

    /// Rejects every setup. While `claim` exists it creates the save instead, then has no view to show.
    /// It logs the number of its arguments and each of them in `args`.
    const SERVER: &str = r#"#!/bin/sh
dir=${0%/*}
echo $# >> "$dir/args"
for arg; do printf '%s\n' "$arg" >> "$dir/args"; done
[ "$1" = --new-state ] && [ ! -e "$2" ] || exit 1
while read -r line; do
    case $line in
        *Hello*) echo '{"version":1}' ;;
        *Query*) echo '{"code":"no_session"}' ;;
        *Open*)
            printf '%s\n' "$line" >> "$dir/opened"
            if [ -e "$dir/claim" ]; then
                echo claimed > "$2"
                echo '{"state":{}}'
            else echo '{"code":"invalid_setup"}'; fi ;;
        *) echo '{"detail":"no frame"}' ;;
    esac
done
"#;

    struct Files(Scratch);

    impl Files {
        fn new() -> Self {
            let files = Self(Scratch::new());
            for (name, text) in [("mapgen", MAPGEN), ("server", SERVER)] {
                files.write(name, text);
                let mode = fs::Permissions::from_mode(0o700);
                fs::set_permissions(files.path(name), mode).unwrap();
            }
            let ids: String = (0..5000).map(|i| format!("map_{i:04}\n")).collect();
            files.write("ids", &ids);
            files
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.0.join(name)
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.path(name), text).unwrap();
        }

        fn remove(&self, name: &str) {
            fs::remove_file(self.path(name)).unwrap();
        }

        /// The lines of a log, none if nothing wrote it.
        fn lines(&self, name: &str) -> Vec<String> {
            let text = fs::read_to_string(self.path(name)).unwrap_or_default();
            text.lines().map(str::to_owned).collect()
        }

        fn server(&self) -> ServerCommand {
            ServerCommand {
                program: self.path("server"),
                mods: Vec::new(),
            }
        }

        fn descriptor(&self) -> Descriptor {
            let mut menu: Value = serde_json::from_slice(&descriptor(&["one", "two"])).unwrap();
            menu["maps"] = json!({"label":"Choose a map","detail":"Map detail",
                "state":self.path("new.state"),"search":"Filter","seed":"Seed","refresh":"Load",
                "loading":"Loading","empty":"None found","invalid":"Bad seed","play":"Play",
                "back":"Back","help":"Map help","occupied":"Path in use."});
            // No file can add mods.
            menu["mods"] = json!(["/json"]);
            menu["maps"]["mods"] = json!(["/json"]);
            menu["entries"][0]["mods"] = json!(["/json"]);
            Descriptor::parse(menu.to_string().as_bytes()).unwrap()
        }

        fn menu(&self) -> Menu {
            Menu::new(Setup {
                descriptor: self.descriptor(),
                server: self.server(),
                bn_root: None,
                tools: Some(Tools {
                    mapgen: self.path("mapgen"),
                    root: "/bn root".into(),
                    server: self.server(),
                }),
            })
        }
    }

    fn maps(h: &mut H) -> &mut Picker {
        h.state_mut().maps.as_mut().unwrap()
    }

    /// Blocks until the worker reports, then hands its result back for the next frame to take.
    /// No frame runs meanwhile, so the worker is told to wait for its generator directly.
    fn report(h: &mut H) {
        if let Some(job) = &mut maps(h).job {
            let _ = job.ended.send(());
            let report = job.result.recv_timeout(Duration::from_secs(60)).unwrap();
            let (tx, result) = mpsc::channel();
            assert!(tx.send(report).is_ok());
            job.result = result;
        }
    }

    fn settle(h: &mut H) {
        report(h);
        h.run_steps(3);
        assert!(!maps(h).busy());
    }

    /// Opens the picker from the main menu by keyboard. The menu selects the first row or the picker.
    fn enter(h: &mut H) {
        while h.state().selected != 2 {
            press(h, Key::ArrowDown);
        }
        press(h, Key::Enter);
        assert!(maps(h).open);
    }

    fn type_text(h: &mut H, text: &str) {
        h.event(Event::Text(text.into()));
        h.run_steps(2);
    }

    fn click_seed(h: &mut H) {
        let field = h.ctx.read_response(Id::new("exp-maps-seed")).unwrap();
        h.drag_at(field.rect.center());
        h.drop_at(field.rect.center());
        h.run_steps(2);
        press(h, Key::End);
    }

    #[test]
    fn the_row_needs_both_the_descriptor_and_the_tools() {
        let files = Files::new();
        let mut menu = files.menu();
        assert_eq!(menu.quit(), 3);
        menu.setup.descriptor = files.descriptor();
        let without_tools = Menu::new(menu.setup);
        let mut plain = files.menu().setup;
        plain.tools = files.menu().maps.map(|maps| maps.tools);
        for menu in [without_tools, Menu::new(plain)] {
            let mut h = open(menu, [480., 320.]);
            assert!(h.query_by_label_contains("Choose a map").is_none());
            press(&mut h, Key::ArrowUp);
            assert_eq!(h.state().selected, 2);
            assert!(press(&mut h, Key::Enter), "the row after the entries quits");
        }
        let mut h = open(files.menu(), [1440., 960.]);
        let top = |label| h.get_by_label_contains(label).rect().top();
        assert!(top("Label two") < top("Choose a map") && top("Choose a map") < top("Leave"));
        press(&mut h, Key::ArrowUp);
        assert!(press(&mut h, Key::Enter));
        assert!(
            files.lines("calls").is_empty(),
            "nothing runs before a choice"
        );
    }

    /// Only the command line adds mods, and only the servers get them.
    #[test]
    fn mods_reach_every_server_start_in_order() {
        for mods in [&[][..], &["/mods/z", "mods with spaces/a", "/mods/b"]] {
            let files = Files::new();
            files.write("setup", r#"{"mods":["/json"]}"#);
            let mut server = files.server();
            server.mods = mods.iter().map(PathBuf::from).collect();
            let [old, new] = ["old.state", "new.state"].map(|name| files.path(name));
            let mut menu = files.menu();
            menu.setup.server = server.clone();
            menu.setup.descriptor.entries[1].state = Some(old.clone());
            menu.maps.as_mut().unwrap().tools.server = server.clone();
            for state in [None, Some(old.as_path())] {
                let direct = ExpGameModel::load(GameFiles {
                    server: &server,
                    scenario: Path::new("/nonexistent/scenario.json"),
                    state,
                });
                assert!(direct.is_err());
            }
            let mut h = open(menu, [480., 320.]);
            for _ in 0..2 {
                press(&mut h, Key::Enter);
                settle_entry(&mut h);
                press(&mut h, Key::ArrowDown);
            }
            enter(&mut h);
            settle(&mut h);
            press(&mut h, Key::Enter);
            settle(&mut h);

            let resume = ["--state", old.to_str().unwrap()];
            let create = ["--new-state", new.to_str().unwrap()];
            let mut wanted = Vec::new();
            for save in [&[][..], &resume, &[], &resume, &create] {
                let args = save
                    .iter()
                    .chain(mods.iter().flat_map(|path| [&"--mod", path]));
                let args: Vec<_> = args.map(|arg| arg.to_string()).collect();
                wanted.push(args.len().to_string());
                wanted.extend(args);
            }
            assert_eq!(files.lines("args"), wanted);
            let calls = ["--list", "--id seed_42"];
            let calls = calls.map(|call| format!("--root /bn root {call} --seed 42"));
            assert_eq!(files.lines("calls"), calls);
        }
    }

    #[test]
    fn keyboard_and_pointer_play_the_filtered_map() {
        for size in [[480., 320.], [1440., 960.]] {
            let files = Files::new();
            let mut h = open(files.menu(), size);
            h.get_by_label("Choose a map Map detail").click();
            h.run_steps(2);
            settle(&mut h);
            assert_eq!(files.lines("calls"), ["--root /bn root --list --seed 42"]);
            assert_eq!(maps(&mut h).shown.len(), 5001);
            assert!(h.query_all_by_label_contains("map_").count() < 60);

            let screen = Rect::from_min_size(egui::Pos2::ZERO, size.into());
            press(&mut h, Key::ArrowUp);
            h.run_steps(2);
            // Top to bottom, none overlaps the next.
            let parts = ["Choose a map", "Load", "map_4999", "Play", "Map help"];
            let rects = parts.map(|label| h.get_by_label(label).rect());
            for (pair, names) in rects.windows(2).zip(parts.windows(2)) {
                assert!(
                    pair[0].bottom() <= pair[1].top(),
                    "{size:?} {names:?} {pair:?}"
                );
            }
            assert!(rects.iter().all(|r| screen.contains_rect(*r)), "{rects:?}");
            press(&mut h, Key::ArrowDown);
            assert_eq!(maps(&mut h).selection().unwrap(), "seed_42");

            type_text(&mut h, "MAP_004");
            assert_eq!(maps(&mut h).shown.len(), 10);
            press(&mut h, Key::ArrowDown);
            press(&mut h, Key::ArrowDown);
            press(&mut h, Key::Enter);
            settle(&mut h);
            h.get_by_label_contains("invalid_setup");
            h.get_by_label("map_0043").click();
            h.run_steps(2);
            settle(&mut h);
            h.get_by_label("Play").click();
            h.run_steps(2);
            settle(&mut h);
            let opened = files.lines("opened");
            assert_eq!(opened.len(), 3);
            for (line, id) in opened.iter().zip(["map_0042", "map_0043", "map_0043"]) {
                let request: Value = serde_json::from_str(line).unwrap();
                assert_eq!(request["setup"], json!({"session":id,"seed":42}));
            }

            type_text(&mut h, "zzz");
            h.get_by_label("None found");
            press(&mut h, Key::Enter);
            assert!(!maps(&mut h).busy());
            h.get_by_label("Back").click();
            h.run_steps(3);
            assert!(h.get_by_label("Choose a map Map detail").is_focused());
            assert!(h.state().game.is_none());
        }
    }

    #[test]
    fn another_seed_needs_its_own_list() {
        let files = Files::new();
        let mut h = open(files.menu(), [480., 320.]);
        enter(&mut h);
        settle(&mut h);
        click_seed(&mut h);
        type_text(&mut h, "x");
        h.get_by_label("Bad seed");
        assert!(h.query_by_label("seed_42").is_none());
        press(&mut h, Key::Enter);
        assert!(!maps(&mut h).busy());

        press(&mut h, Key::Backspace);
        h.run_steps(2);
        h.get_by_label("seed_42");
        assert!(h.query_by_label("Bad seed").is_none());
        type_text(&mut h, "3");
        assert!(h.query_by_label("seed_42").is_none());
        assert!(maps(&mut h).selection().is_none());
        assert_eq!(files.lines("calls").len(), 1, "typing generates nothing");
        h.get_by_label("Load").click();
        h.run_steps(2);
        settle(&mut h);
        h.get_by_label("seed_423");

        click_seed(&mut h);
        // A digit and Enter in one frame belong to the new seed, never to the list still in view.
        h.event(Event::Text("1".into()));
        press(&mut h, Key::Enter);
        settle(&mut h);
        h.get_by_label("seed_4231");
        press(&mut h, Key::Escape);
        enter(&mut h);
        h.get_by_label("seed_4231");
        let seeds = ["42", "423", "4231"].map(|n| format!("--root /bn root --list --seed {n}"));
        assert_eq!(files.lines("calls"), seeds);
    }

    #[test]
    fn back_ends_the_worker_and_blocks_its_game() {
        let files = Files::new();
        files.write("slow", "");
        files.write("mute", "");
        let mut h = open(files.menu(), [480., 320.]);
        let began = Instant::now();
        enter(&mut h);
        h.get_by_label_contains("Loading");
        // Time for the generator to close its streams, so only its exit is outstanding.
        let job = maps(&mut h).job.as_ref().unwrap();
        let early = job.result.recv_timeout(Duration::from_millis(300));
        assert!(early.is_err(), "the generator still runs");
        assert!(!press(&mut h, Key::Escape), "Escape only leaves the picker");
        files.remove("mute");
        assert!(!maps(&mut h).open);
        settle(&mut h);
        assert_eq!(h.state().error, None);

        files.remove("slow");
        enter(&mut h);
        settle(&mut h);
        files.write("slow", "");
        press(&mut h, Key::Enter);
        press(&mut h, Key::Enter);
        let job = maps(&mut h).job.as_ref().unwrap();
        let early = job.result.recv_timeout(Duration::from_millis(300));
        assert!(early.is_err(), "the generator still runs");
        press(&mut h, Key::Escape);
        settle(&mut h);
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "the children were killed"
        );
        let starts = files.lines("calls");
        assert_eq!(starts.iter().filter(|c| c.contains("--id")).count(), 1);
        assert!(files.lines("opened").is_empty() && h.state().game.is_none());
        assert!(
            press(&mut h, Key::Escape),
            "Escape quits the main menu again"
        );

        let gate = Mutex::new(Gate {
            cancelled: true,
            ..Default::default()
        });
        let start = Launch {
            server: &files.server(),
            state: &files.path("new.state"),
            occupied: "",
            setup: json!({}),
            gate: &gate,
        };
        assert!(launch(start).is_err() && files.lines("opened").is_empty());
        assert!(!gate.lock().unwrap().committed);
    }

    /// `cat` runs until its input closes.
    #[test]
    fn a_frame_reports_the_exit_and_a_dropped_job_kills() {
        let files = Files::new();
        let mut h = open(files.menu(), [480., 320.]);
        for exits in [true, false] {
            let mut child = Command::new("cat").stdin(Stdio::piped()).spawn().unwrap();
            let input = child.stdin.take();
            let gate = Arc::new(Mutex::new(Gate {
                child: Some(child),
                ..Default::default()
            }));
            let (ended, exit) = mpsc::channel();
            let (_worker, result) = mpsc::channel();
            maps(&mut h).job = Some(Job {
                id: None,
                gate: gate.clone(),
                ended,
                result,
            });
            h.step();
            assert!(exit.try_recv().is_err(), "the generator still runs");
            let wait = || gate.lock().unwrap().child.as_mut().unwrap().wait().unwrap();
            if exits {
                drop(input);
                assert!(wait().success());
                h.step();
            } else {
                maps(&mut h).job = None;
                assert!(!wait().success(), "killed, with its input still open");
            }
            assert!(exit.try_recv().is_ok());
        }
    }

    #[test]
    fn a_committed_start_runs_to_its_end() {
        let files = Files::new();
        let mut h = open(files.menu(), [480., 320.]);
        enter(&mut h);
        settle(&mut h);
        let (tx, result) = mpsc::channel();
        let gate = Arc::new(Mutex::new(Gate {
            committed: true,
            ..Default::default()
        }));
        maps(&mut h).job = Some(Job {
            id: Some("map_0001".into()),
            gate: gate.clone(),
            ended: mpsc::channel().0,
            result,
        });
        press(&mut h, Key::Escape);
        h.get_by_label("Back").click();
        h.run_steps(2);
        assert!(maps(&mut h).open && maps(&mut h).busy());
        assert!(!gate.lock().unwrap().cancelled);
        assert!(tx.send(Err("broken".into())).is_ok());
        h.run_steps(2);
        h.get_by_label("broken");
        press(&mut h, Key::Escape);
        assert!(!maps(&mut h).open);
    }

    #[test]
    fn a_failed_start_keeps_its_save_and_a_retry_is_refused() {
        let files = Files::new();
        files.write("claim", "");
        let mut h = open(files.menu(), [480., 320.]);
        enter(&mut h);
        settle(&mut h);
        press(&mut h, Key::Enter);
        settle(&mut h);
        let state = files.path("new.state");
        h.get_by_label(&format!("Path in use. {}: no frame", state.display()));
        press(&mut h, Key::ArrowDown);
        press(&mut h, Key::Enter);
        settle(&mut h);
        h.get_by_label_contains("Path in use. ");
        assert!(h.query_by_label_contains("no frame").is_none());
        press(&mut h, Key::Escape);
        assert_eq!(files.lines("opened").len(), 1);
        assert_eq!(files.lines("new.state"), ["claimed"]);
    }

    #[test]
    fn errors_stay_visible_and_can_be_retried() {
        let files = Files::new();
        files.write("fail", "");
        let mut h = open(files.menu(), [480., 320.]);
        enter(&mut h);
        settle(&mut h);
        h.get_by_label("error: broken checkout");
        maps(&mut h).tools.mapgen = "/nonexistent/mapgen".into();
        press(&mut h, Key::Enter);
        settle(&mut h);
        h.get_by_label_contains("/nonexistent/mapgen: ");
        maps(&mut h).tools.mapgen = files.path("mapgen");
        files.remove("fail");
        press(&mut h, Key::Enter);
        settle(&mut h);
        h.get_by_label("seed_42");
        assert_eq!(maps(&mut h).error, None);
    }

    /// The real server creates the save once and refuses it from then on, also when it appears between
    /// Query and Open.
    #[test]
    #[ignore = "needs EXP_SERVER and EXP_SCENARIO"]
    fn a_live_map_never_replaces_a_save() {
        let path = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let files = Files::new();
        fs::copy(path("EXP_SCENARIO"), files.path("setup")).unwrap();
        let state = files.path("new.state");
        let start = || {
            let mut menu = files.menu();
            menu.maps.as_mut().unwrap().tools.server.program = path("EXP_SERVER");
            let mut h = open(menu, [1440., 960.]);
            enter(&mut h);
            settle(&mut h);
            press(&mut h, Key::Enter);
            report(&mut h);
            h
        };
        // Not even a file that is no save.
        files.write("new.state", "other");
        let mut h = start();
        h.run_steps(2);
        h.get_by_label_contains("Path in use. ");
        assert_eq!(files.lines("new.state"), ["other"]);
        files.remove("new.state");

        let mut h = start();
        maps(&mut h).leave();
        assert!(maps(&mut h).open, "the open game cannot be abandoned");
        h.run_steps(2);
        assert!(h.state().game.is_some());
        let before = fs::read(&state).unwrap();

        let mut h = start();
        h.run_steps(2);
        h.get_by_label_contains("Path in use. ");
        assert!(h.state().game.is_none());
        assert!(fs::read(&state).unwrap() == before, "the save changed");

        let late = ExpGameModel::open(Connection {
            server: &ServerCommand {
                program: path("EXP_SERVER"),
                mods: Vec::new(),
            },
            state: Some(("--new-state", &files.path("late.state"))),
            setup: || {
                files.write("late.state", "winner");
                Ok(serde_json::from_slice(&fs::read(path("EXP_SCENARIO"))?)?)
            },
        });
        assert!(late.is_err());
        assert_eq!(files.lines("late.state"), ["winner"]);
    }
}
