//! The only place the example knows the server's wire format.
#[path = "hud.rs"]
mod hud;
pub fn app(model: ExpGameModel) -> bn_client_egui::App<ExpGameModel> {
    bn_client_egui::App::new(model)
        .with_game_layout(hud::layout())
        .with_avatar_in_view()
}

use bn_client_core::sidebar::{Line, Span};
use bn_client_egui::{
    ActionEntry, Cell, GameModel, Layer, Pos, Rgb, fonts,
    kit::tokens,
    protocol::{ItemList, ItemListId, PanelKind, Screen, Text},
    transport::Waker,
};
use eframe::egui;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Arc, mpsc},
};

pub fn configure(ctx: &egui::Context, root: Option<&Path>) {
    tokens::apply(ctx);
    hud::configure(ctx, root);
    match root {
        Some(root) => fonts::install_terminal(ctx, root),
        None => fonts::install_bundled(ctx),
    }
}

#[derive(Deserialize)]
struct Binding {
    id: String,
    name: String,
    keys: Vec<String>,
    action: Option<Value>,
}

#[derive(Deserialize)]
struct Readout {
    label: String,
    value: String,
    state: String,
}

#[derive(Deserialize)]
struct Frame {
    readouts: BTreeMap<String, Readout>,
    history: Vec<[String; 2]>,
    bearings: Vec<[String; 3]>,
    session: String,
    actor: String,
    epoch: u64,
    revision: u64,
    position: [i32; 3],
    viewport: View,
    bindings: Vec<Binding>,
    status: Vec<String>,
    character: Vec<[String; 2]>,
    carried: Vec<[String; 2]>,
    terrain_below: BTreeMap<char, char>,
    /// What the player sees of the viewport. Without it every square shows.
    vision: Option<Vision>,
    /// By palette key, the tile ids to try in order after the palette's own.
    #[serde(default)]
    tile_fallbacks: BTreeMap<char, Vec<String>>,
    /// By palette key, the symbol the thing has in the game, which the key itself need not be.
    #[serde(default)]
    tile_symbols: BTreeMap<char, char>,
    labels: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Vision {
    /// One row per viewport row: `1` for a square in sight, `0` for one that is not.
    visible: Vec<String>,
    below: Vec<Projection>,
}

/// A square of a lower level, seen through the opening above it.
#[derive(Deserialize)]
struct Projection {
    position: [i32; 3],
    /// Key into the viewport's palette.
    glyph: char,
    actor: Option<Actor>,
    description: String,
}

#[derive(Deserialize)]
struct View {
    origin: [i32; 3],
    rows: Vec<String>,
    palette: BTreeMap<char, String>,
    actors: Vec<Actor>,
    inventory: Option<Inventory>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Actor {
    id: u32,
    role: String,
    position: [i32; 3],
}
#[derive(Deserialize)]
struct Inventory {
    items: Vec<Gear>,
}
#[derive(Deserialize)]
struct Gear {
    item: Item,
    ground: Option<[i32; 3]>,
    can_take: bool,
}
#[derive(Deserialize)]
struct Item {
    id: String,
    name: String,
    worn: bool,
    mass_g: u32,
}

struct Server {
    child: Child,
    reader: BufReader<ChildStdout>,
    counter: u64,
    previous: Option<Arc<Scene>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

impl Server {
    fn exchange(&mut self, req: Value) -> io::Result<Vec<u8>> {
        let writer = self.child.stdin.as_mut().unwrap();
        serde_json::to_writer(&mut *writer, &req)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        let mut line = Vec::new();
        self.reader
            .by_ref()
            .take(2 * 1024 * 1024 + 1)
            .read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete server reply",
            ));
        }
        Ok(line)
    }

    fn ask(&mut self, request: Value) -> io::Result<Value> {
        Ok(serde_json::from_slice(&self.exchange(request)?)?)
    }

    fn view(&mut self) -> io::Result<Arc<Scene>> {
        #[derive(Deserialize)]
        struct Desktop {
            frame: Option<Frame>,
            detail: Option<String>,
        }
        let bytes = self.exchange(json!({"op":"Desktop","radius":31}))?;
        // Decode straight from the wire, avoiding a second tree of JSON objects for every actor.
        let reply: Desktop = serde_json::from_slice(&bytes)?;
        let frame = reply
            .frame
            .ok_or_else(|| io::Error::other(reply.detail.unwrap_or_default()))?;
        let scene = Arc::new(Scene::from_frame(frame, self.previous.as_deref())?);
        self.previous = Some(scene.clone());
        Ok(scene)
    }

    fn send(&mut self, mut request: Value) -> io::Result<Update> {
        self.counter += 1;
        request["request"] = json!(format!(
            "egui-{}-{}-{}",
            request["epoch"], request["expect_revision"], self.counter
        ));
        let reply = self.ask(request)?;
        if reply["status"] == "Rejected" {
            return Ok(Update::Rejected(
                reply["detail"].as_str().unwrap_or_default().to_owned(),
            ));
        }
        if reply["status"] != "Completed" {
            return Err(io::Error::other(reply.to_string()));
        }
        Ok(Update::Scene(self.view()?))
    }
}

#[derive(Default)]
struct Items {
    names: Vec<String>,
    ids: Vec<String>,
    cells: Vec<Cell>,
}

struct Scene {
    frame: Frame,
    size: Pos,
    cells: Vec<Arc<Cell>>,
    actor_at: Vec<Option<usize>>,
    dynamic: Vec<bool>,
    terrain: Vec<char>,
    inventory: Items,
    ground: Items,
    sheet: Screen,
    pack: Screen,
}

fn xy([x, y, _]: [i32; 3]) -> Pos {
    Pos { x, y }
}

fn panel(id: &str, title: &str, column: &str, lines: &[[String; 2]]) -> io::Result<Screen> {
    let rows: Vec<_> = lines
        .iter()
        .enumerate()
        .map(|(n, [name, value])| {
            json!({
                "id":format!("{id}:{n}"),"label":name,"description":"","denial":"",
                "enabled":true,"selectable":false,"selected":false,
                "columns":[{"key":"value","label":column,"value":value}]
            })
        })
        .collect();
    Ok(serde_json::from_value(json!({
        "screen_id":id,"role":"dialog","title":title,"affordances":[],
        "root":{"kind":"list","id":id,"selection":"none","rows":rows,"total":lines.len(),
            "columns":[{"key":"value","label":column}]}
    }))?)
}

fn worn(id: &str) -> Layer {
    let mut overlay = layer(&format!("overlay_male_worn_{id}"), '\0', Rgb::default());
    overlay.fallbacks.push(format!("overlay_worn_{id}"));
    overlay
}

fn layer(id: &str, glyph: char, color: Rgb) -> Layer {
    Layer {
        id: id.to_owned(),
        glyph,
        color,
        ..Default::default()
    }
}

fn push(cell: &mut Cell, layer: Layer, desc: &str) {
    if layer.glyph != '\0' {
        cell.glyph = layer.glyph;
        cell.color = layer.color;
        cell.desc = desc.into();
        cell.id.clone_from(&layer.id);
    }
    cell.layers.push(layer);
}

impl Scene {
    fn index(&self, p: Pos) -> Option<usize> {
        ((0..self.size.x).contains(&p.x) && (0..self.size.y).contains(&p.y))
            .then(|| (p.y * self.size.x + p.x) as usize)
    }

    fn from_frame(frame: Frame, previous: Option<&Scene>) -> io::Result<Self> {
        let v = &frame.viewport;
        let labels = &frame.labels;
        for key in [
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
        ] {
            if !labels.contains_key(key) {
                return Err(io::Error::other(format!("missing field {key}")));
            }
        }
        let size = Pos {
            x: v.rows.first().map_or(0, |r| r.chars().count()) as i32,
            y: v.rows.len() as i32,
        };
        if !(1..=63).contains(&size.x) || !(1..=63).contains(&size.y) {
            return Err(io::Error::other("invalid viewport"));
        }
        let index = |at: [i32; 3]| {
            let offset = |axis: usize, len| {
                at[axis]
                    .checked_sub(v.origin[axis])
                    .filter(|d| (0..len).contains(d))
            };
            match (offset(0, size.x), offset(1, size.y)) {
                (Some(x), Some(y)) if at[2] == v.origin[2] => Ok((y * size.x + x) as usize),
                _ => Err(io::Error::other("invalid viewport position")),
            }
        };
        // A cell is reusable only at the same absolute position, with identical terrain,
        // actor, palette and tile lookups. Rebuild player and dropped-item squares on both
        // sides of a move, including a rewind. Only the preceding view is retained.
        let previous = previous.filter(|p| {
            p.frame.viewport.origin[2] == v.origin[2]
                && p.frame.viewport.palette == v.palette
                && p.frame.terrain_below == frame.terrain_below
                && p.frame.tile_fallbacks == frame.tile_fallbacks
                && p.frame.tile_symbols == frame.tile_symbols
                && p.frame.labels == frame.labels
                && p.frame.epoch == frame.epoch
        });
        let count = (size.x * size.y) as usize;
        let mut actor_at = vec![None; count];
        for (i, actor) in v.actors.iter().enumerate() {
            actor_at[index(actor.position)?] = Some(i);
        }
        let mut dynamic = vec![false; count];
        dynamic[index(frame.position)?] = true;
        for at in v
            .inventory
            .iter()
            .flat_map(|inv| &inv.items)
            .filter_map(|g| g.ground)
        {
            dynamic[index(at)?] = true;
        }
        // Hidden and projected squares are dynamic too, so neither outlives its frame.
        let mut visible = vec![true; count];
        let mut projected: BTreeMap<usize, (&Projection, u8)> = BTreeMap::new();
        if let Some(vision) = &frame.vision {
            let mask = &vision.visible;
            if mask.len() != v.rows.len()
                || mask.iter().any(|row| {
                    row.len() != size.x as usize || row.bytes().any(|b| !matches!(b, b'0' | b'1'))
                })
            {
                return Err(io::Error::other("invalid visibility mask"));
            }
            for (i, bit) in mask.iter().flat_map(|row| row.bytes()).enumerate() {
                visible[i] = bit == b'1';
                dynamic[i] |= !visible[i];
            }
            for below in &vision.below {
                let [x, y, z] = below.position;
                let i = index([x, y, v.origin[2]])?;
                let depth = v.origin[2]
                    .checked_sub(z)
                    .and_then(|d| u8::try_from(d).ok())
                    .filter(|d| *d > 0)
                    .ok_or_else(|| io::Error::other("invalid projection level"))?;
                if !v.palette.contains_key(&below.glyph) {
                    return Err(io::Error::other("unknown glyph"));
                }
                if below
                    .actor
                    .as_ref()
                    .is_some_and(|a| a.position != below.position)
                {
                    return Err(io::Error::other("invalid projection actor"));
                }
                if projected.insert(i, (below, depth)).is_some() {
                    return Err(io::Error::other("duplicate projection"));
                }
                dynamic[i] = true;
            }
        }
        let fallbacks = |key: &char| frame.tile_fallbacks.get(key).cloned().unwrap_or_default();
        let symbol = |key: &char| frame.tile_symbols.get(key).copied();
        // Every hidden square shares this cell and nothing is pushed onto it. Its glyph is a space,
        // since the ASCII map paints the default NUL as text.
        let blank = Arc::new(Cell {
            glyph: ' ',
            ..Default::default()
        });
        let mut reused = vec![false; count];
        let mut cells = Vec::with_capacity(count);
        for (y, row) in v.rows.iter().enumerate() {
            if row.chars().count() != size.x as usize {
                return Err(io::Error::other("ragged viewport"));
            }
            for (x, ch) in row.chars().enumerate() {
                let here = cells.len();
                if !visible[here] {
                    cells.push(blank.clone());
                    continue;
                }
                let abs = xy(v.origin)
                    + Pos {
                        x: x as i32,
                        y: y as i32,
                    };
                if !dynamic[here]
                    && let Some(old) = previous
                    && let Some(i) = old.index(abs - xy(old.frame.viewport.origin))
                    && !old.dynamic[i]
                    && old.terrain[i] == ch
                    && old.actor_at[i].map(|k| &old.frame.viewport.actors[k])
                        == actor_at[here].map(|k| &v.actors[k])
                {
                    cells.push(old.cells[i].clone());
                    reused[here] = true;
                    continue;
                }
                let (ch, depth) = projected
                    .get(&here)
                    .map_or((ch, 0), |(p, depth)| (p.glyph, *depth));
                let id = v
                    .palette
                    .get(&ch)
                    .ok_or_else(|| io::Error::other("unknown glyph"))?;
                let color = match ch {
                    '~' => Rgb(68, 158, 222),
                    'T' | 'o' | 'b' => Rgb(83, 166, 99),
                    '.' => Rgb(141, 162, 114),
                    '#' | '%' => Rgb(211, 210, 195),
                    _ => Rgb(179, 159, 127),
                };
                let mut cell = Cell {
                    depth,
                    ..Default::default()
                };
                let mut terrain = layer(id, symbol(&ch).unwrap_or(ch), color);
                terrain.fallbacks = fallbacks(&ch);
                if let Some((key, base)) = frame
                    .terrain_below
                    .get(&ch)
                    .and_then(|g| v.palette.get_key_value(g))
                {
                    let mut ground = layer(base, symbol(key).unwrap_or('\0'), color);
                    ground.fallbacks = fallbacks(key);
                    ground.terrain = true;
                    cell.layers.push(ground);
                } else {
                    terrain.terrain = true;
                }
                terrain.seed =
                    (v.origin[0] as u32 + x as u32) ^ ((v.origin[1] as u32 + y as u32) << 16);
                push(&mut cell, terrain, id);
                cells.push(Arc::new(cell));
            }
        }
        let mut inventory = Items::default();
        let mut ground = Items::default();
        let mut outfit = vec![];
        for gear in v.inventory.iter().flat_map(|inv| &inv.items) {
            let item = &gear.item;
            let mut sprite = layer(&item.id, '*', Rgb(211, 156, 55));
            sprite.item = true;
            if let Some(at) = gear.ground {
                let i = index(at)?;
                if visible[i] {
                    push(Arc::make_mut(&mut cells[i]), sprite.clone(), &item.name);
                }
                if !gear.can_take {
                    continue;
                }
            } else if item.worn {
                outfit.push(worn(&item.id));
                continue;
            }
            let list = if gear.can_take {
                &mut ground
            } else {
                &mut inventory
            };
            list.names.push(item.name.clone());
            list.ids.push(item.id.clone());
            let mut cell = Cell::default();
            push(&mut cell, sprite, &item.name);
            list.cells.push(cell);
        }
        // An actor below lies under one on this level.
        let below = projected
            .iter()
            .filter_map(|(&i, (p, _))| Some(io::Result::Ok((i, p.actor.as_ref()?))));
        let level = v.actors.iter().map(|a| Ok((index(a.position)?, a)));
        for entry in below.chain(level) {
            let (i, actor) = entry?;
            if reused[i] || !visible[i] {
                continue;
            }
            let cell = Arc::make_mut(&mut cells[i]);
            let (id, glyph, color) = match actor.role.as_str() {
                "Npc" => ("npc_male", '@', Rgb(98, 190, 240)),
                _ => ("mon_dog", 'd', Rgb(205, 125, 88)),
            };
            let mut sprite = layer(id, glyph, color);
            sprite.creature = true;
            push(cell, sprite, labels.get(&actor.role).unwrap_or(&actor.role));
            if actor.role == "Npc" {
                // Cosmetic clothing variants only. They never enter the inventory.
                let coat = ["hoodie", "jacket_light", "jacket_leather"][actor.id as usize % 3];
                cell.layers
                    .extend(["jeans", "boots", "tshirt", coat, "hat_ball"].map(worn));
            }
        }
        let here = index(frame.position)?;
        if visible[here] {
            let player = Arc::make_mut(&mut cells[here]);
            let mut sprite = layer("player_male", '@', Rgb(248, 210, 75));
            sprite.creature = true;
            push(player, sprite, &labels["player"]);
            player.layers.extend(outfit);
        }
        // The engine's own words for a square seen through an opening replace the ids and labels above.
        for (&i, (below, _)) in &projected {
            if visible[i] {
                Arc::make_mut(&mut cells[i])
                    .desc
                    .clone_from(&below.description);
            }
        }
        let label = |key: &str| labels.get(key).map(String::as_str).unwrap_or_default();
        let sheet = panel(
            "character",
            &labels["character"],
            label("value"),
            &frame.character,
        )?;
        let pack = panel(
            "inventory",
            &labels["inventory"],
            label("mass"),
            &frame.carried,
        )?;
        let terrain = v.rows.iter().flat_map(|r| r.chars()).collect();
        Ok(Self {
            frame,
            size,
            cells,
            actor_at,
            dynamic,
            terrain,
            inventory,
            ground,
            sheet,
            pack,
        })
    }
}

enum Update {
    Scene(Arc<Scene>),
    Rejected(String),
}

pub struct ExpGameModel {
    scene: Arc<Scene>,
    tx: mpsc::SyncSender<(Value, Waker)>,
    rx: mpsc::Receiver<io::Result<Update>>,
    wake: Waker,
    busy: bool,
    stopped: bool,
    log: Vec<String>,
    pending: std::collections::VecDeque<String>,
}

/// How to start the server. Only the command line supplies it, never a file.
#[derive(Clone)]
pub struct ServerCommand {
    pub program: PathBuf,
    /// Mod directories in load order.
    pub mods: Vec<PathBuf>,
}

/// A game of a scenario file, or its save if that exists.
pub struct GameFiles<'a> {
    pub server: &'a ServerCommand,
    pub scenario: &'a Path,
    pub state: Option<&'a Path>,
}

/// A server to start. `setup` runs only if the server has no session yet.
pub struct Connection<'a, F> {
    pub server: &'a ServerCommand,
    /// The save after its option: `--state` resumes it, `--new-state` refuses one that exists.
    pub state: Option<(&'a str, &'a Path)>,
    pub setup: F,
}

impl ExpGameModel {
    /// `load` without mods, for the live tests that include this file.
    #[allow(dead_code)]
    pub fn connect(server: &Path, scenario: &Path, state: Option<&Path>) -> io::Result<Self> {
        let server = &ServerCommand {
            program: server.to_path_buf(),
            mods: Vec::new(),
        };
        Self::load(GameFiles {
            server,
            scenario,
            state,
        })
    }

    pub fn load(files: GameFiles) -> io::Result<Self> {
        Self::open(Connection {
            server: files.server,
            state: files.state.map(|path| ("--state", path)),
            setup: || Ok(serde_json::from_slice(&std::fs::read(files.scenario)?)?),
        })
    }

    pub fn open<F: FnOnce() -> io::Result<Value>>(
        connection: Connection<'_, F>,
    ) -> io::Result<Self> {
        let mut cmd = Command::new(&connection.server.program);
        if let Some((option, path)) = connection.state {
            cmd.arg(option).arg(path);
        }
        for path in &connection.server.mods {
            cmd.arg("--mod").arg(path);
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let reader = BufReader::new(child.stdout.take().unwrap());
        let mut server = Server {
            child,
            reader,
            counter: 0,
            previous: None,
        };
        let hello = server.ask(json!({"op":"Hello"}))?;
        if hello["version"] != 1 {
            return Err(io::Error::other(hello.to_string()));
        }
        let mut result = server.ask(json!({"op":"Query"}))?;
        if result["code"] == "no_session" {
            let setup = (connection.setup)()?;
            result = server.ask(json!({"op":"Open","version":1,"setup":setup}))?;
        }
        if !result["state"].is_object() {
            return Err(io::Error::other(result.to_string()));
        }
        let scene = server.view()?;
        let log = Vec::new();
        let (tx, requests) = mpsc::sync_channel::<(Value, Waker)>(1);
        let (events, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("exp-stdio".into())
            .spawn(move || {
                for (request, wake) in requests {
                    let reply = server.send(request);
                    let failed = reply.is_err();
                    if events.send(reply).is_err() {
                        break;
                    }
                    wake();
                    if failed {
                        break;
                    }
                }
            })?;
        Ok(Self {
            scene,
            tx,
            rx,
            wake: Arc::new(|| {}),
            busy: false,
            stopped: false,
            log,
            pending: Default::default(),
        })
    }

    fn submit(&mut self, action: Value) -> bool {
        if self.busy || self.stopped {
            return false;
        }
        let f = &self.scene.frame;
        let request = json!({"op":"Submit","session":f.session,"actor":f.actor,
            "epoch":f.epoch,"expect_revision":f.revision,"action":action});
        self.busy = self.tx.try_send((request, self.wake.clone())).is_ok();
        self.busy
    }
    fn items(&self, list: ItemListId) -> &Items {
        match list {
            ItemListId::Ground => &self.scene.ground,
            ItemListId::Inventory => &self.scene.inventory,
        }
    }
}

impl GameModel for ExpGameModel {
    fn set_waker(&mut self, wake: Waker) {
        self.wake = wake;
    }
    fn busy(&self) -> bool {
        self.busy
    }
    fn poll(&mut self) {
        if !self.busy {
            return;
        }
        let update = match self.rx.try_recv() {
            Ok(u) => u,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(e) => Err(io::Error::other(e)),
        };
        self.busy = false;
        match update {
            Ok(Update::Rejected(error)) => self.say(error),
            Ok(Update::Scene(scene)) => {
                self.scene = scene;
                self.log.clear();
            }
            Err(e) => {
                self.stopped = true;
                self.say(e.to_string());
            }
        }
        while !self.busy
            && let Some(key) = self.pending.pop_front()
        {
            self.press(&key);
        }
    }
    fn display_default(&self) -> Option<(bool, String)> {
        Some((true, "UNDEAD_PEOPLE_BASE".into()))
    }
    fn actions(&self) -> Vec<ActionEntry> {
        self.scene
            .frame
            .bindings
            .iter()
            .map(|b| ActionEntry {
                id: b.id.clone(),
                name: b.name.clone(),
                keys: b.keys.clone(),
            })
            .collect()
    }
    fn press(&mut self, key: &str) -> bool {
        if self.busy && self.key_bound(key) {
            // Resolve deadlines and revisions against the next committed frame.
            if self.pending.len() < 32 {
                self.pending.push_back(key.to_owned());
            }
            return true;
        }
        let Some(b) = self
            .scene
            .frame
            .bindings
            .iter()
            .find(|b| b.keys.iter().any(|k| k == key))
        else {
            return false;
        };
        self.invoke_action(&b.id.clone())
    }
    fn key_bound(&self, key: &str) -> bool {
        self.scene
            .frame
            .bindings
            .iter()
            .any(|b| b.keys.iter().any(|k| k == key))
    }
    fn local_action(&self, id: &str) -> bool {
        self.scene
            .frame
            .bindings
            .iter()
            .any(|b| b.id == id && b.action.is_none())
    }
    fn invoke_action(&mut self, id: &str) -> bool {
        self.scene
            .frame
            .bindings
            .iter()
            .find(|b| b.id == id)
            .and_then(|b| b.action.clone())
            .is_some_and(|a| self.submit(a))
    }
    fn aim(&mut self, _at: Pos, click: bool) -> bool {
        // A click during a command is ignored here, so the map keeps marking the square already sent.
        click && self.busy
    }
    fn travel(&mut self, at: Pos) {
        if self.scene.index(at).is_none() {
            return;
        }
        // The frame's origin is absolute and may be negative. The view shows its level only.
        let Pos { x, y } = self.origin() + at;
        let z = self.scene.frame.viewport.origin[2];
        self.submit(json!({"kind":"Travel","target":[x, y, z]}));
    }
    fn watched_panel(&self, panel: PanelKind) -> Option<&Screen> {
        Some(match panel {
            PanelKind::Inventory => &self.scene.pack,
            PanelKind::Character => &self.scene.sheet,
        })
    }
    fn origin(&self) -> Pos {
        xy(self.scene.frame.viewport.origin)
    }
    fn size(&self) -> Pos {
        self.scene.size
    }
    fn player(&self) -> Pos {
        xy(self.scene.frame.position) - self.origin()
    }
    fn cell(&self, at: Pos) -> Cell {
        self.render_cell(at).into_owned()
    }
    fn render_cell(&self, at: Pos) -> std::borrow::Cow<'_, Cell> {
        match self.scene.index(at) {
            Some(i) => std::borrow::Cow::Borrowed(&self.scene.cells[i]),
            None => std::borrow::Cow::Owned(Cell::default()),
        }
    }
    fn sidebar(&self) -> Vec<Line> {
        self.scene
            .frame
            .status
            .iter()
            .map(|text| {
                vec![Span {
                    text: text.clone(),
                    color: self.colors().resolve("light_gray").0,
                    gauge: None,
                }]
            })
            .collect()
    }
    fn item_lists(&self) -> Vec<ItemList> {
        let label = |k: &str| Text::Plain(self.scene.frame.labels[k].clone());
        vec![
            ItemList {
                id: ItemListId::Ground,
                label: label("ground"),
                verb: label("take"),
            },
            ItemList {
                id: ItemListId::Inventory,
                label: label("inventory"),
                verb: label("drop"),
            },
        ]
    }
    fn inventory(&self) -> &[String] {
        &self.scene.inventory.names
    }
    fn inventory_cells(&self) -> &[Cell] {
        &self.scene.inventory.cells
    }
    fn inventory_ids(&self) -> Vec<String> {
        self.scene.inventory.ids.clone()
    }
    fn ground(&self) -> &[String] {
        &self.scene.ground.names
    }
    fn ground_cells(&self) -> &[Cell] {
        &self.scene.ground.cells
    }
    fn ground_ids(&self) -> Vec<String> {
        self.scene.ground.ids.clone()
    }
    fn item_ids(&self, list: ItemListId, rows: std::ops::Range<usize>) -> Vec<String> {
        self.items(list).ids[rows].to_vec()
    }
    fn pick_up(&mut self, id: &str) {
        self.submit(json!({"kind":"TakeItem","id":id}));
    }
    fn drop_item(&mut self, id: &str) {
        self.submit(json!({"kind":"DropItem","id":id}));
    }
    fn log_label(&self) -> Option<String> {
        Some(self.scene.frame.labels["log"].clone())
    }
    fn messages(&self) -> &[String] {
        &self.log
    }
    fn say(&mut self, line: String) {
        if self.log.len() >= 64 {
            self.log.remove(0);
        }
        self.log.push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wire frame of one row: a grate `A` over soil `B`, soil alone, and the player on floor `C`.
    /// The fields of `extra` are added or replace these.
    fn frame(extra: Value) -> Frame {
        let labels: BTreeMap<_, _> = [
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
        .map(|key| (key, key))
        .into();
        let mut wire = json!({
            "session":"tiles","actor":"player","epoch":1,"revision":1,"position":[2, 0, 0],
            "viewport":{"origin":[0, 0, 0],"rows":["ABC"],"actors":[],"inventory":null,
                "palette":{"A":"t_grate","B":"t_soil","C":"t_floor"}},
            "bindings":[],"readouts":{},"history":[],"bearings":[],"status":[],"character":[],
            "carried":[],"terrain_below":{"A":"B"},"labels":labels
        });
        for (key, value) in extra.as_object().unwrap() {
            wire[key] = value.clone();
        }
        serde_json::from_str(&wire.to_string()).unwrap()
    }

    pub(super) fn scene(extra: Value, previous: Option<&Scene>) -> Scene {
        Scene::from_frame(frame(extra), previous).unwrap()
    }

    fn mapped() -> Value {
        json!({
            "tile_fallbacks":{"A":["t_grate_b", "t_grate_a"],"B":["t_dirt"]},
            "tile_symbols":{"A":"#","B":"."}
        })
    }

    #[test]
    fn tile_alternatives_and_symbols_reach_both_terrain_layers() {
        let scene = scene(mapped(), None);
        let [grate, soil] = [&scene.cells[0], &scene.cells[1]];
        assert_eq!((grate.glyph, grate.id.as_str()), ('#', "t_grate"));
        assert_eq!(grate.desc, "t_grate");
        let [below, top] = grate.layers.as_slice() else {
            panic!("{:?}", grate.layers);
        };
        assert_eq!((below.id.as_str(), below.glyph), ("t_soil", '.'));
        assert_eq!(below.fallbacks, ["t_dirt"]);
        assert!(below.terrain && !top.terrain);
        assert_eq!((top.id.as_str(), top.glyph), ("t_grate", '#'));
        assert_eq!(top.fallbacks, ["t_grate_b", "t_grate_a"]);

        assert_eq!((soil.glyph, soil.id.as_str()), ('.', "t_soil"));
        assert_eq!(soil.layers[0].fallbacks, ["t_dirt"]);
        // The player's own sprite stays on top of a square without an entry in either map.
        let player = &scene.cells[2];
        assert_eq!((player.glyph, player.layers[0].glyph), ('@', 'C'));
    }

    #[test]
    fn frames_without_tile_lookups_keep_the_palette_keys() {
        let scene = scene(json!({}), None);
        let grate = &scene.cells[0];
        assert_eq!((grate.glyph, grate.id.as_str()), ('A', "t_grate"));
        let glyphs: Vec<_> = grate.layers.iter().map(|l| l.glyph).collect();
        assert_eq!(glyphs, ['\0', 'A']);
        assert!(grate.layers.iter().all(|l| l.fallbacks.is_empty()));
        assert_eq!(scene.cells[1].glyph, 'B');
    }

    #[test]
    fn cells_are_shared_until_a_tile_lookup_or_layer_changes() {
        let old = scene(mapped(), None);
        let same = scene(mapped(), Some(&old));
        for i in 0..2 {
            assert!(Arc::ptr_eq(&old.cells[i], &same.cells[i]), "cell {i}");
        }
        let with = |key: &str, value: Value| {
            let mut extra = mapped();
            extra[key] = value;
            extra
        };
        let changes = [
            with(
                "tile_fallbacks",
                json!({"A":["t_grate_a", "t_grate_b"],"B":["t_dirt"]}),
            ),
            with(
                "tile_fallbacks",
                json!({"A":["t_grate_b", "t_grate_a"],"B":["t_mud"]}),
            ),
            with("tile_symbols", json!({"A":"+","B":"."})),
            with("tile_symbols", json!({"A":"#","B":","})),
            with("terrain_below", json!({"A":"C"})),
            with("terrain_below", json!({})),
            json!({}),
        ];
        for extra in changes {
            let next = scene(extra.clone(), Some(&old));
            assert_ne!(old.cells[0], next.cells[0], "{extra}");
            assert_eq!(next.cells, scene(extra.clone(), None).cells, "{extra}");
        }
    }

    /// `mapped` with a visibility mask of its one row and the squares seen below.
    fn seen(mask: &str, below: Value) -> Value {
        let mut extra = mapped();
        extra["vision"] = json!({"visible":[mask],"below":below});
        extra
    }

    /// A grate over soil two levels under the second square, with a resident on it.
    fn lower() -> Value {
        json!({"position":[1, 0, -2],"glyph":"A","description":"a grate far below",
            "actor":{"id":4,"role":"Npc","position":[1, 0, -2]}})
    }

    #[test]
    fn hidden_squares_expose_nothing() {
        let mut extra = seen("000", json!([lower()]));
        extra["viewport"] = json!({"origin":[0, 0, 0],"rows":["A?C"],
            "palette":{"A":"t_grate","B":"t_soil","C":"t_floor"},
            "actors":[{"id":1,"role":"Dog","position":[0, 0, 0]}],
            "inventory":{"items":[{"ground":[0, 0, 0],"can_take":false,
                "item":{"id":"rock","name":"rock","worn":false,"mass_g":1}}]}});
        let blank = Cell {
            glyph: ' ',
            ..Cell::default()
        };
        for (i, cell) in scene(extra, None).cells.iter().enumerate() {
            assert_eq!(**cell, blank, "cell {i}");
        }
    }

    #[test]
    fn hidden_squares_share_one_cell() {
        // Drawing the actor below the second square would split it off.
        let scene = scene(seen("001", json!([lower()])), None);
        assert!(Arc::ptr_eq(&scene.cells[0], &scene.cells[1]));
        assert!(!Arc::ptr_eq(&scene.cells[0], &scene.cells[2]));
    }

    #[test]
    fn a_projection_draws_the_lower_terrain_and_its_actor() {
        let scene = scene(seen("111", json!([lower()])), None);
        let cell = &scene.cells[1];
        assert_eq!((cell.glyph, cell.id.as_str()), ('@', "npc_male"));
        assert_eq!((cell.desc.as_str(), cell.depth), ("a grate far below", 2));
        let ids: Vec<_> = cell.layers.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids[..3], ["t_soil", "t_grate", "npc_male"]);
        assert_eq!(cell.layers[0].fallbacks, ["t_dirt"]);
        assert_eq!(cell.layers[1].fallbacks, ["t_grate_b", "t_grate_a"]);
        assert_eq!(cell.layers[1].glyph, '#');
        assert!(cell.layers[2].creature);
        assert_eq!(scene.cells[0].depth, 0);

        let mut bare = lower();
        bare["actor"] = Value::Null;
        let scene = self::scene(seen("111", json!([bare])), None);
        let cell = &scene.cells[1];
        assert_eq!((cell.glyph, cell.id.as_str()), ('#', "t_grate"));
        assert_eq!(cell.desc, "a grate far below");
    }

    #[test]
    fn a_frame_without_vision_shows_every_square() {
        let plain = scene(mapped(), None);
        let mut null = mapped();
        null["vision"] = Value::Null;
        assert_eq!(plain.cells, scene(null, None).cells);
        assert_eq!(plain.cells, scene(seen("111", json!([])), None).cells);
    }

    #[test]
    fn a_vision_change_rebuilds_only_the_squares_it_touches() {
        let with = |key: &str, value: Value| {
            let mut below = lower();
            below[key] = value;
            seen("111", json!([below]))
        };
        // Each frame follows the one before it, and the first square stays in plain sight.
        let frames = [
            seen("111", json!([])),
            seen("101", json!([])),
            seen("111", json!([])),
            seen("111", json!([lower()])),
            with("glyph", json!("C")),
            with("description", json!("soil")),
            with("actor", json!({"id":4,"role":"Dog","position":[1, 0, -2]})),
            with("actor", Value::Null),
            seen("101", json!([lower()])),
            mapped(),
        ];
        let mut old = scene(mapped(), None);
        for (n, extra) in frames.into_iter().enumerate() {
            let next = scene(extra.clone(), Some(&old));
            assert!(Arc::ptr_eq(&old.cells[0], &next.cells[0]), "frame {n}");
            assert_eq!(next.cells, scene(extra, None).cells, "frame {n}");
            assert_eq!(old.cells[1] == next.cells[1], n == 0, "frame {n}");
            old = next;
        }
    }

    #[test]
    fn malformed_vision_is_an_error() {
        let error = |extra: Value| Scene::from_frame(frame(extra), None).err();
        assert!(error(seen("101", json!([lower()]))).is_none());
        for mask in ["", "11", "1111", "1x1", "1é"] {
            assert!(error(seen(mask, json!([]))).is_some(), "{mask}");
        }
        for rows in [json!([]), json!(["111", "111"])] {
            let mut extra = seen("111", json!([]));
            extra["vision"]["visible"] = rows.clone();
            assert!(error(extra).is_some(), "{rows}");
        }
        for at in [
            [3, 0, -1],
            [-1, 0, -1],
            [1, 1, -1],
            [1, 0, 0],
            [1, 0, 1],
            [1, 0, -256],
            [i32::MIN, i32::MAX, i32::MIN],
        ] {
            let mut below = lower();
            below["position"] = json!(at);
            below["actor"] = Value::Null;
            assert!(error(seen("111", json!([below]))).is_some(), "{at:?}");
        }
        let mut unknown = lower();
        unknown["glyph"] = json!("Z");
        let mut strayed = lower();
        strayed["actor"]["position"] = json!([1, 0, 0]);
        for below in [
            json!([unknown]),
            json!([strayed]),
            json!([lower(), lower()]),
        ] {
            assert!(error(seen("111", below.clone())).is_some(), "{below}");
        }
    }
}
