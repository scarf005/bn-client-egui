//! Two players at one keyboard. The server keeps the beat and the rules. This view paints its latest
//! `PartyView` and forwards one command for each key press.
use crate::model::ServerCommand;
use bn_client_egui::kit::tokens::{BAD, BAND, BORDER, GAUGE, GOOD, TEXT};
use eframe::egui::{
    self, Align2, Color32 as Color, Event, FontId, Key, Painter, Rect, Stroke, StrokeKind, Ui,
    emath::GuiRounding as _,
    pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

/// How long the worker waits for a key press before it asks for the party again.
const POLL: Duration = Duration::from_millis(500);
const FRAME: Duration = Duration::from_millis(16);
const REPLY_LIMIT: u64 = 2 * 1024 * 1024;
/// In player order, like `KEYS`.
const COLORS: [Color; 2] = [
    Color::from_rgb(0xff, 0xb6, 0x2e),
    Color::from_rgb(0x4c, 0xc9, 0xf0),
];
const PULSE: Color = Color::from_rgb(0xe0, 0x38, 0x68);
const STAMINA: Color = Color::from_rgb(0x4a, 0x7f, 0xd8);
const HEADER: f32 = 112.;
/// The largest square of the map.
const CELL: f32 = 48.;
const CARD: f32 = 82.;
const KEYS: [[(Key, [i32; 3]); 4]; 2] = [
    [
        (Key::W, [0, -1, 0]),
        (Key::A, [-1, 0, 0]),
        (Key::S, [0, 1, 0]),
        (Key::D, [1, 0, 0]),
    ],
    [
        (Key::ArrowUp, [0, -1, 0]),
        (Key::ArrowLeft, [-1, 0, 0]),
        (Key::ArrowDown, [0, 1, 0]),
        (Key::ArrowRight, [1, 0, 0]),
    ],
];

#[derive(Deserialize)]
struct View {
    title: String,
    controls: String,
    session: String,
    epoch: u64,
    revision: u64,
    at_s: u64,
    bpm: u16,
    /// Milliseconds into the current beat when the server answered.
    phase_ms: u32,
    /// The map from the world's origin, one character for each square.
    rows: Vec<String>,
    #[serde(default)]
    enemies: Vec<[i32; 3]>,
    queued: Vec<String>,
    players: BTreeMap<String, Player>,
}

#[derive(Deserialize)]
struct Player {
    position: [i32; 3],
    player: Stats,
    ready_at: u64,
    feedback: Option<String>,
}

#[derive(Deserialize)]
struct Stats {
    body: Body,
    max_hp: u16,
    max_stamina: u16,
}

#[derive(Deserialize)]
struct Body {
    hp: [u16; 6],
    stamina: u16,
}

#[derive(Deserialize)]
#[serde(tag = "status")]
enum Reply {
    Party { view: Box<View> },
    Rejected { detail: String },
}

impl Reply {
    fn view(self) -> io::Result<Arc<View>> {
        match self {
            Self::Party { view } => Ok(view.into()),
            Self::Rejected { detail } => Err(io::Error::other(detail)),
        }
    }
}

struct Server {
    child: Child,
    reader: BufReader<ChildStdout>,
}

impl Drop for Server {
    fn drop(&mut self) {
        // The server exits when its input ends.
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(program: &Path) -> io::Result<Self> {
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let reader = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { child, reader })
    }

    fn ask(&mut self, request: &Value) -> io::Result<Reply> {
        let writer = self.child.stdin.as_mut().unwrap();
        writer.write_all(format!("{request}\n").as_bytes())?;
        let mut line = Vec::new();
        self.reader
            .by_ref()
            .take(REPLY_LIMIT)
            .read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(serde_json::from_slice(&line)?)
    }
}

/// The ids of the first player and its peer.
fn actors(request: &Value, view: &View) -> io::Result<[String; 2]> {
    let peer = request["peers"][0]["actor"].as_str();
    let mut ids = view.players.keys();
    match (ids.find(|id| Some(id.as_str()) != peer), peer) {
        (Some(first), Some(peer)) if view.players.len() == 2 => Ok([first.clone(), peer.into()]),
        _ => Err(io::Error::other("--coop needs a scenario for two players")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Press {
    player: usize,
    action: InputAction,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum InputAction {
    Move([i32; 3]),
    Activity(&'static str),
}

impl InputAction {
    fn wire(self) -> Value {
        match self {
            Self::Move(delta) => json!({"kind":"Move","delta":delta}),
            Self::Activity(task) => json!({"kind":"Activity","task":task}),
        }
    }
}

/// The bound keys that went down since the last frame. A held key counts once.
fn presses(input: &egui::InputState) -> Vec<Press> {
    let keys = input.events.iter().filter_map(|event| match event {
        Event::Key {
            key,
            pressed: true,
            repeat: false,
            ..
        } => Some(*key),
        _ => None,
    });
    keys.filter_map(|key| {
        let activity = match key {
            Key::C => Some((0, "Craft")),
            Key::X => Some((0, "Examine")),
            Key::K => Some((1, "Craft")),
            Key::L => Some((1, "Examine")),
            Key::G => Some((0, "Pickup")),
            Key::T => Some((0, "TearCurtains")),
            Key::F => Some((0, "Wear")),
            Key::I => Some((1, "Pickup")),
            Key::O => Some((1, "TearCurtains")),
            Key::P => Some((1, "Wear")),
            _ => None,
        };
        if let Some((player, task)) = activity {
            return Some(Press {
                player,
                action: InputAction::Activity(task),
            });
        }
        KEYS.iter().enumerate().find_map(|(player, keys)| {
            let &(_, delta) = keys.iter().find(|(bound, _)| *bound == key)?;
            Some(Press {
                player,
                action: InputAction::Move(delta),
            })
        })
    })
    .collect()
}

/// What the worker heard last. The worker replaces it in place, so a hidden window collects no backlog.
#[derive(Clone)]
struct Latest {
    view: Arc<View>,
    received: Instant,
    /// Why the server refused a player's command, until the next beat or accepted command.
    refusal: Option<(usize, String)>,
    failure: Option<String>,
}

impl Latest {
    fn new(view: Arc<View>) -> Self {
        Self {
            view,
            received: Instant::now(),
            refusal: None,
            failure: None,
        }
    }
}

/// Owns the conversation with the server until the window drops its end of `presses`.
struct Worker<F> {
    ask: F,
    actors: [String; 2],
    presses: mpsc::Receiver<Press>,
    latest: Arc<Mutex<Latest>>,
}

impl<F: FnMut(&Value) -> io::Result<Reply>> Worker<F> {
    fn run(mut self) {
        if let Err(error) = self.serve() {
            self.latest.lock().unwrap().failure = Some(error.to_string());
        }
    }

    fn serve(&mut self) -> io::Result<()> {
        let mut sent = 0;
        loop {
            // Poll at the next beat. Key presses wake the worker immediately.
            let delay = {
                let latest = self.latest.lock().unwrap();
                let view = &latest.view;
                let remaining = 60_000u64
                    .div_ceil(u64::from(view.bpm.max(1)))
                    .saturating_sub(view.phase_ms.into());
                Duration::from_millis(remaining)
                    .saturating_sub(latest.received.elapsed())
                    .min(POLL)
                    .max(FRAME)
            };
            let press = match self.presses.recv_timeout(delay) {
                Ok(press) => Some(press),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            };
            // A command names the revision it is for, and the painted one may be a beat old.
            let view = (self.ask)(&json!({"op":"Query"}))?.view()?;
            let request = press.map(|press| {
                sent += 1;
                json!({"op":"Submit","session":view.session,"epoch":view.epoch,
                    "actor":self.actors[press.player],"expect_revision":view.revision,
                    "request":format!("coop-{sent}"),
                    "action":press.action.wire()})
            });
            {
                let mut latest = self.latest.lock().unwrap();
                let refusal = latest.refusal.take();
                let same_beat = latest.view.revision == view.revision;
                *latest = Latest::new(view);
                latest.refusal = refusal.filter(|_| same_beat);
            }
            if let (Some(press), Some(request)) = (press, request) {
                let reply = (self.ask)(&request)?;
                let mut latest = self.latest.lock().unwrap();
                match reply {
                    Reply::Party { view } => *latest = Latest::new(view.into()),
                    Reply::Rejected { detail } => latest.refusal = Some((press.player, detail)),
                }
            }
        }
    }
}

/// How far the current beat has come, from 0 to 1. It only moves the indicator between two answers.
fn phase(view: &View, elapsed: Duration) -> f32 {
    let ms = f64::from(view.phase_ms) + elapsed.as_secs_f64() * 1000.;
    (ms * f64::from(view.bpm) / 60_000.).fract() as f32
}

fn bar(painter: &Painter, rect: Rect, [value, max]: [u16; 2], color: Color) {
    painter.rect_filled(rect, 2., GAUGE);
    let part = (f32::from(value) / f32::from(max.max(1))).min(1.);
    let filled = Rect::from_min_size(rect.min, vec2(rect.width() * part, rect.height()));
    painter.rect_filled(filled, 2., color);
}

/// The map scaled to fit an area, with square cells on whole pixels.
struct Grid {
    galley: Arc<egui::Galley>,
    rect: Rect,
    cell: f32,
    /// Moves a glyph to the middle of its cell.
    inset: f32,
}

impl Grid {
    fn new(ui: &Ui, rows: &[String], area: Rect) -> Self {
        let columns = rows.iter().map(|row| row.chars().count()).max();
        let size = vec2(columns.unwrap_or(0).max(1) as f32, rows.len().max(1) as f32);
        let scale = ui.pixels_per_point();
        let fit = (area.size() / size).min_elem().min(CELL);
        let cell = (fit * scale).floor().max(1.) / scale;
        let font = FontId::monospace(cell * 0.8);
        let advance = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '#'));
        let format = TextFormat {
            extra_letter_spacing: cell - advance,
            line_height: Some(cell),
            ..TextFormat::simple(font, TEXT)
        };
        // egui keeps the laid out text from the last frame, so an unchanged map is not laid out again.
        let galley = ui
            .painter()
            .layout_job(LayoutJob::single_section(rows.join("\n"), format));
        let min = (area.center() - size * cell / 2.).round_to_pixels(scale);
        Self {
            galley,
            rect: Rect::from_min_size(min, size * cell),
            cell,
            inset: (cell - advance) / 2.,
        }
    }

    fn square(&self, [x, y, _]: [i32; 3]) -> Rect {
        let min = self.rect.min + vec2(x as f32, y as f32) * self.cell;
        Rect::from_min_size(min, egui::Vec2::splat(self.cell))
    }
}

pub struct Party {
    latest: Arc<Mutex<Latest>>,
    actors: [String; 2],
    tx: mpsc::Sender<Press>,
}

impl Party {
    /// Starts the server with the `OpenParty` request in the file at `scenario`.
    pub fn open(server: &ServerCommand, scenario: &Path) -> io::Result<Self> {
        let request: Value = serde_json::from_slice(&std::fs::read(scenario)?)?;
        let mut server = Server::start(&server.program)?;
        let view = server.ask(&request)?.view()?;
        let actors = actors(&request, &view)?;
        let latest = Arc::new(Mutex::new(Latest::new(view)));
        let (tx, presses) = mpsc::channel();
        let worker = Worker {
            ask: move |request: &Value| server.ask(request),
            actors: actors.clone(),
            presses,
            latest: latest.clone(),
        };
        std::thread::Builder::new()
            .name("exp-party".into())
            .spawn(move || worker.run())?;
        Ok(Self { latest, actors, tx })
    }

    pub fn title(&self) -> String {
        self.latest.lock().unwrap().view.title.clone()
    }

    fn header(&self, ui: &Ui, view: &View, phase: f32) {
        let area = ui.max_rect();
        let width = ((area.width() - HEADER) / 2. - 16.).clamp(0., 264.);
        let size = vec2(width, CARD);
        let top = area.center().y - CARD / 2.;
        let cards = [pos2(area.left(), top), pos2(area.right() - width, top)];
        for (index, (min, actor)) in cards.into_iter().zip(&self.actors).enumerate() {
            if let Some(player) = view.players.get(actor) {
                let painter = ui.painter_at(Rect::from_min_size(min, size));
                let queued = view.queued.contains(actor);
                Card {
                    index,
                    player,
                    queued,
                    recovering: player.ready_at > view.at_s,
                }
                .paint(&painter);
            }
        }

        // The core flashes on the beat, and the ring closes on it in time for the next one.
        let center = area.center();
        let flash = (1. - phase).powi(3);
        let painter = ui.painter();
        painter.circle_filled(center, 32. + 8. * flash, BAND.lerp_to_gamma(PULSE, flash));
        painter.circle_stroke(center, 32., Stroke::new(2., PULSE));
        let ring = Stroke::new(3., PULSE.gamma_multiply(phase));
        painter.circle_stroke(center, 54. - 22. * phase, ring);
        let font = FontId::monospace(26.);
        painter.text(center, Align2::CENTER_CENTER, view.bpm, font, Color::WHITE);
    }

    fn map(&self, ui: &Ui, view: &View, phase: f32) {
        let grid = Grid::new(ui, &view.rows, ui.max_rect().shrink(8.));
        let painter = ui.painter();
        let flash = BORDER.lerp_to_gamma(PULSE, (1. - phase).powi(3));
        let edge = Stroke::new(2., flash);
        painter.rect_stroke(grid.rect.expand(4.), 2., edge, StrokeKind::Outside);
        let origin = grid.rect.min + vec2(grid.inset, 0.);
        for &at in &view.enemies {
            painter.rect_filled(grid.square(at), 2., BAD.gamma_multiply(0.6));
        }
        painter.galley(origin, grid.galley.clone(), TEXT);
        for (index, actor) in self.actors.iter().enumerate() {
            let Some(player) = view.players.get(actor) else {
                continue;
            };
            let square = grid.square(player.position);
            painter.rect_filled(square, 2., COLORS[index]);
            let font = FontId::monospace(grid.cell * 0.8);
            let center = square.center();
            painter.text(center, Align2::CENTER_CENTER, index + 1, font, Color::BLACK);
            if view.queued.contains(actor) {
                let ring = Stroke::new(2., Color::WHITE);
                painter.rect_stroke(square, 2., ring, StrokeKind::Outside);
            }
        }
    }
}

struct Card<'a> {
    index: usize,
    player: &'a Player,
    queued: bool,
    /// Still paying for the last action.
    recovering: bool,
}

impl Card<'_> {
    /// Fills the clip rectangle: the marker and the queue light, the body parts, the stamina.
    fn paint(&self, painter: &Painter) {
        const GAP: f32 = 4.;
        let Stats {
            body,
            max_hp,
            max_stamina,
        } = &self.player.player;
        let area = painter.clip_rect();
        let color = COLORS[self.index];
        let small = FontId::monospace(12.);

        let badge = Rect::from_min_size(area.min, vec2(32., 32.));
        let fill = if self.recovering {
            color.gamma_multiply(0.4)
        } else {
            color
        };
        painter.rect_filled(badge, 2., fill);
        let font = FontId::monospace(24.);
        let center = badge.center();
        painter.text(
            center,
            Align2::CENTER_CENTER,
            self.index + 1,
            font,
            Color::BLACK,
        );
        let light = badge.right_center() + vec2(20., 0.);
        painter.circle_stroke(light, 8., Stroke::new(2., color));
        if self.queued {
            painter.circle_filled(light, 8., color);
        }

        if let Some(message) = &self.player.feedback {
            painter.text(
                light + vec2(14., 0.),
                Align2::LEFT_CENTER,
                message,
                small.clone(),
                BAD,
            );
        }
        let width = (area.width() - 5. * GAP) / 6.;
        for (part, &hp) in body.hp.iter().enumerate() {
            let min = area.min + vec2(part as f32 * (width + GAP), 40.);
            let rect = Rect::from_min_size(min, vec2(width, 18.));
            let health = f32::from(hp) / f32::from((*max_hp).max(1));
            let color = BAD.lerp_to_gamma(GOOD, health.min(1.));
            bar(painter, rect, [hp, *max_hp], color.gamma_multiply(0.6));
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                hp,
                small.clone(),
                TEXT,
            );
        }
        let rect = Rect::from_min_size(area.min + vec2(0., 64.), vec2(area.width(), 18.));
        bar(painter, rect, [body.stamina, *max_stamina], STAMINA);
        let stamina = format!("{} / {max_stamina}", body.stamina);
        painter.text(rect.center(), Align2::CENTER_CENTER, stamina, small, TEXT);
    }
}

impl eframe::App for Party {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        for press in ui.input(presses) {
            // The worker ends only after a failure, which the footer shows.
            let _ = self.tx.send(press);
        }
        let Latest {
            view,
            received,
            refusal,
            failure,
        } = self.latest.lock().unwrap().clone();
        // A beat without a server would be a lie, so the indicator rests.
        let phase = match failure {
            Some(_) => 1.,
            None => phase(&view, received.elapsed()),
        };
        egui::Panel::top("party-title").show(ui, |ui| {
            ui.vertical_centered(|ui| ui.heading(&view.title));
        });
        egui::Panel::top("party-header")
            .exact_size(HEADER + 16.)
            .show(ui, |ui| self.header(ui, &view, phase));
        egui::Panel::bottom("party-footer").show(ui, |ui| {
            ui.vertical_centered(|ui| {
                let (color, text) = match (failure.as_deref(), &refusal) {
                    (Some(error), _) => (BAD, error),
                    (None, Some((player, detail))) => (COLORS[*player], detail.as_str()),
                    // Keeps the height of the footer, and with it the scale of the map.
                    (None, None) => (TEXT, " "),
                };
                ui.colored_label(color, text);
                ui.label(&view.controls);
            });
        });
        egui::CentralPanel::default().show(ui, |ui| self.map(ui, &view, phase));
        if failure.is_none() {
            ui.ctx().request_repaint_after(FRAME);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::App as _;
    use egui_kittest::{Harness, kittest::Queryable};

    fn wire(revision: u64) -> Value {
        let player = |position: [i32; 3], stamina: u16| {
            json!({"position":position,"ready_at":0,"moves":0,"player":{
                "body":{"hp":[84, 60, 84, 30, 84, 0],"stamina":stamina,"thirst":0},
                "max_hp":84,"max_stamina":10000,"speed":100}})
        };
        json!({"title":"Title","controls":"Controls","session":"s1","epoch":1,
            "revision":revision,"at_s":revision,"bpm":120,"phase_ms":0,"queued":["ana"],
            "rows":["##########","#........#","#....#...#","##########"],
            "players":{"ana":player([1, 2, 0], 9000),"zoe":player([8, 1, 0], 4000)}})
    }

    fn view(revision: u64) -> Box<View> {
        Box::new(serde_json::from_value(wire(revision)).unwrap())
    }

    /// The host is `zoe`, although `ana` sorts before it.
    fn seats() -> [String; 2] {
        ["zoe", "ana"].map(str::to_owned)
    }

    fn party() -> (Party, mpsc::Receiver<Press>) {
        let (tx, sent) = mpsc::channel();
        let latest = Arc::new(Mutex::new(Latest::new(view(0).into())));
        let actors = seats();
        (Party { latest, actors, tx }, sent)
    }

    fn harness(party: Party) -> Harness<'static, Party> {
        let mut configured = false;
        Harness::builder()
            .with_size([960., 640.])
            .with_max_steps(1)
            .build_ui_state(
                move |ui, party: &mut Party| {
                    if !std::mem::replace(&mut configured, true) {
                        crate::model::configure(ui.ctx(), None);
                    }
                    party.ui(ui, &mut eframe::Frame::_new_kittest());
                },
                party,
            )
    }

    /// Runs the worker over `events` with a server that answers from `ask`, and returns the requests.
    fn serve(
        events: &[Press],
        mut ask: impl FnMut(&Value) -> io::Result<Reply>,
    ) -> (Vec<Value>, Latest) {
        let (tx, presses) = mpsc::channel();
        events.iter().for_each(|press| tx.send(*press).unwrap());
        // The worker still sends what was pressed before the window closed.
        drop(tx);
        let mut requests = Vec::new();
        let latest = Arc::new(Mutex::new(Latest::new(view(0).into())));
        Worker {
            ask: |request: &Value| {
                requests.push(request.clone());
                ask(request)
            },
            actors: seats(),
            presses,
            latest: latest.clone(),
        }
        .run();
        let latest = latest.lock().unwrap().clone();
        (requests, latest)
    }

    const EAST: Press = Press {
        player: 0,
        action: InputAction::Move([1, 0, 0]),
    };
    const NORTH: Press = Press {
        player: 1,
        action: InputAction::Move([0, -1, 0]),
    };

    #[test]
    fn the_first_player_is_the_one_who_is_no_peer() {
        let request = json!({"op":"OpenParty","peers":[{"actor":"ana"}]});
        assert_eq!(actors(&request, &view(0)).unwrap(), seats());
        assert!(actors(&json!({"op":"OpenParty"}), &view(0)).is_err());
        let mut crowd = view(0);
        let third = view(0).players.remove("ana").unwrap();
        crowd.players.insert("third".into(), third);
        assert!(actors(&request, &crowd).is_err());
    }

    #[test]
    fn each_press_is_one_command_for_the_revision_just_read() {
        let mut revision = 6;
        let (requests, latest) = serve(&[EAST, NORTH], |request| {
            revision += u64::from(request["op"] == "Query");
            Ok(Reply::Party {
                view: view(revision),
            })
        });
        let submit = |actor: &str, revision: u64, n: u64, delta: [i32; 3]| {
            json!({"op":"Submit","session":"s1","epoch":1,"actor":actor,
                "expect_revision":revision,"request":format!("coop-{n}"),
                "action":{"kind":"Move","delta":delta}})
        };
        let query = json!({"op":"Query"});
        let expected = [
            query.clone(),
            submit("zoe", 7, 1, [1, 0, 0]),
            query,
            submit("ana", 8, 2, [0, -1, 0]),
        ];
        assert_eq!(requests, expected);
        assert_eq!(latest.view.revision, 8);
        assert!(latest.refusal.is_none() && latest.failure.is_none());
    }

    #[test]
    fn a_refusal_lasts_for_its_beat() {
        // The last press is accepted, so only the beat can clear the refusal before it.
        for (next, kept) in [(5, true), (6, false)] {
            let mut answers = vec![
                Ok(Reply::Party { view: view(5) }),
                Ok(Reply::Rejected {
                    detail: "already_queued".into(),
                }),
                Ok(Reply::Party { view: view(next) }),
                Err(io::Error::other("gone")),
            ]
            .into_iter();
            let (_, latest) = serve(&[EAST, NORTH], |_| answers.next().unwrap());
            let refusal = kept.then(|| (0, "already_queued".to_owned()));
            assert_eq!(latest.refusal, refusal);
            assert_eq!(latest.view.revision, next);
            assert_eq!(latest.failure.as_deref(), Some("gone"));
        }
    }

    #[test]
    fn an_idle_worker_queries_until_the_window_closes() {
        let (tx, presses) = mpsc::channel();
        let (asked, queries) = mpsc::channel();
        let worker = Worker {
            ask: move |request: &Value| {
                asked.send(request.clone()).unwrap();
                Ok(Reply::Party { view: view(0) })
            },
            actors: seats(),
            presses,
            latest: Arc::new(Mutex::new(Latest::new(view(0).into()))),
        };
        let thread = std::thread::spawn(move || worker.run());
        for _ in 0..3 {
            assert_eq!(queries.recv().unwrap(), json!({"op":"Query"}));
        }
        drop(tx);
        thread.join().unwrap();
    }

    /// Answers every request with `view` and leaves `closed` when its input ends.
    #[cfg(unix)]
    const SERVER: &str = r#"#!/bin/sh
dir=${0%/*}
while IFS= read -r line; do
    printf '%s\n' "$line" >> "$dir/requests"
    cat "$dir/view"
done
echo > "$dir/closed"
"#;

    #[cfg(unix)]
    #[test]
    fn closing_the_window_ends_the_server() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = std::env::temp_dir().join(format!("exp-party-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let scenario = json!({"op":"OpenParty","version":1,"bpm":120,"setup":{},
            "peers":[{"actor":"ana"}]});
        let answer = json!({"status":"Party","view":wire(3)});
        fs::write(dir.join("view"), format!("{answer}\n")).unwrap();
        fs::write(dir.join("coop.json"), format!("{scenario:#}")).unwrap();
        let program = dir.join("server");
        fs::write(&program, SERVER).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();

        let mods = Vec::new();
        let party = Party::open(&ServerCommand { program, mods }, &dir.join("coop.json")).unwrap();
        assert_eq!(party.actors, seats());
        let latest = Arc::downgrade(&party.latest);
        party.tx.send(EAST).unwrap();
        drop(party);
        // The worker lets go of its state after it has waited for the server.
        let start = Instant::now();
        while latest.strong_count() > 0 {
            assert!(start.elapsed() < Duration::from_secs(10), "still running");
            std::thread::yield_now();
        }
        assert!(dir.join("closed").exists());
        let requests = fs::read_to_string(dir.join("requests")).unwrap();
        let requests: Vec<Value> = requests
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(requests[0], scenario);
        let submits = requests.iter().filter(|r| r["op"] == "Submit");
        assert_eq!(submits.count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_held_key_is_one_press_and_both_players_share_a_frame() {
        let (party, sent) = party();
        let mut h = harness(party);
        let press = |key, pressed| {
            h.event(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            });
        };
        press(Key::D, true);
        press(Key::ArrowUp, true);
        press(Key::Space, true);
        // What the system sends while a key stays down.
        press(Key::D, true);
        press(Key::ArrowUp, false);
        press(Key::ArrowUp, true);
        h.step();
        let presses: Vec<_> = sent.try_iter().collect();
        assert_eq!(presses, [EAST, NORTH, NORTH]);
        h.step();
        assert!(sent.try_iter().next().is_none());
    }

    #[test]
    fn the_indicator_starts_over_on_each_beat() {
        let mut view = view(0);
        view.phase_ms = 125;
        for (ms, expected) in [(0, 0.25), (250, 0.75), (375, 0.), (500, 0.25)] {
            let phase = phase(&view, Duration::from_millis(ms));
            assert!((phase - expected).abs() < 1e-4, "{ms}: {phase}");
        }
    }

    #[test]
    fn glyphs_stay_in_the_squares_of_the_grid() {
        let mut rows = vec!["#.".repeat(66); 132];
        rows[131] = "#".into();
        for scale in [1., 1.25, 2.] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let mut seen = 0;
            let _ = ctx.run_ui(Default::default(), |ui| {
                let area = Rect::from_min_size(pos2(10., 20.), vec2(1200., 900.));
                let grid = Grid::new(ui, &rows, area);
                assert!(area.contains_rect(grid.rect), "{:?}", grid.rect);
                let origin = grid.rect.min + vec2(grid.inset, 0.);
                assert_eq!(grid.galley.rows.len(), rows.len());
                for (y, row) in grid.galley.rows.iter().enumerate() {
                    for (x, glyph) in row.glyphs.iter().enumerate() {
                        let left = origin.x + row.pos.x + glyph.pos.x;
                        let middle = pos2(
                            left + glyph.advance_width / 2.,
                            origin.y + row.rect().center().y,
                        );
                        let center = grid.square([x as i32, y as i32, 0]).center();
                        assert!(middle.distance(center) < 0.5, "{scale} {x},{y}");
                        seen += 1;
                    }
                }
            });
            assert_eq!(seen, 131 * 132 + 1);
        }
    }

    #[test]
    fn the_words_come_from_the_server() {
        let (party, _sent) = party();
        assert_eq!(party.title(), "Title");
        let latest = party.latest.clone();
        let mut h = harness(party);
        h.step();
        h.get_by_label("Title");
        h.get_by_label("Controls");
        latest.lock().unwrap().refusal = Some((1, "already_queued".into()));
        h.step();
        h.get_by_label("already_queued");
        latest.lock().unwrap().failure = Some("gone".into());
        h.step();
        h.get_by_label("gone");
    }

    #[test]
    fn empty_maps_and_small_windows_still_draw() {
        let (party, _sent) = party();
        let latest = party.latest.clone();
        let mut h = harness(party);
        for rows in [vec![], vec![String::new()]] {
            let mut view = view(0);
            view.rows = rows;
            *latest.lock().unwrap() = Latest::new(view.into());
            for size in [[960., 640.], [80., 60.]] {
                h.set_size(size.into());
                h.step();
            }
        }
    }

    /// Set `SHOT_DIR` to look at the view.
    #[test]
    #[ignore = "needs a wgpu adapter and SHOT_DIR"]
    fn shot() {
        let dir = std::env::var_os("SHOT_DIR").expect("SHOT_DIR");
        for (name, size) in [
            ("party.png", [1440., 960.]),
            ("party-small.png", [520., 480.]),
        ] {
            let mut h = harness(party().0);
            h.set_size(size.into());
            h.step();
            h.step();
            h.render()
                .unwrap()
                .save(Path::new(&dir).join(name))
                .unwrap();
        }
    }
}
