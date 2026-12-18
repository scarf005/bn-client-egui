//! The only place the example knows the server's wire format.
#[path = "choices.rs"]
mod choices;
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
    interaction::InvokeError,
    kit::tokens,
    protocol::{InvokeArgs, ItemList, ItemListId, PanelKind, Screen, Text, TileAction},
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
    #[serde(default)]
    menus: BTreeMap<String, choices::Choices>,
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
    /// The menu of movement modes. Without it the client has none to open.
    movement: Option<choices::Choices>,
    /// The menu of things to eat, likewise.
    consume: Option<choices::Choices>,
    /// The menu of a game that is over. It opens by itself.
    game_over: Option<choices::Choices>,
    /// By actor id, the look of each actor that is hostile to the player.
    #[serde(default)]
    threats: BTreeMap<u32, Threat>,
}

impl Frame {
    fn sighting<'a>(&'a self, actor: &'a Actor) -> (&'a Actor, Option<&'a Threat>) {
        (actor, self.threats.get(&actor.id))
    }
}

#[derive(Deserialize, PartialEq, Eq)]
struct Threat {
    sprite: String,
    symbol: char,
    description: String,
}

#[derive(Deserialize)]
struct Vision {
    /// One row per viewport row: `1` for a square in sight, `0` for one that is not.
    visible: Vec<String>,
    below: Vec<Projection>,
    /// What the player remembers of hidden squares, in viewport order.
    #[serde(default)]
    remembered: Vec<Run>,
}

/// Remembered squares next to each other in one viewport row.
#[derive(Deserialize)]
struct Run {
    /// The first square, counted row by row from the viewport's corner.
    start: u16,
    /// One key into the viewport's palette per square.
    tiles: String,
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
    /// The game's item type, which only picks the sprite. Entries of one type are still separate items.
    type_id: Option<String>,
    ground: Option<[i32; 3]>,
    can_take: bool,
    /// The engine's text for the row that picks this up, which tells alike items nearby apart.
    pickup_label: Option<String>,
}

impl Gear {
    /// What its row in a list is called. Everything but a pickup row goes by the item's own name.
    fn row_name(&self) -> &str {
        match &self.pickup_label {
            Some(label) if self.can_take => label,
            _ => &self.item.name,
        }
    }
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

    /// Asks for a route, which changes nothing in the game. Only a broken pipe is an error here.
    fn route(&mut self, request: Value) -> io::Result<Update> {
        let target = request["target"].clone();
        let reply = self.exchange(request)?;
        Ok(Update::Route(read_route(&reply, &target)))
    }
}

/// The steps of a `Route` reply, or why there are none to show.
fn read_route(reply: &[u8], target: &Value) -> Result<Vec<[i32; 3]>, String> {
    #[derive(Deserialize)]
    #[serde(tag = "status")]
    enum Reply {
        Route {
            steps: Vec<[i32; 3]>,
        },
        Rejected {
            #[serde(default)]
            detail: String,
        },
    }
    match serde_json::from_slice(reply) {
        Ok(Reply::Route { steps }) if steps.last().is_none_or(|last| json!(last) == *target) => {
            Ok(steps)
        }
        Ok(Reply::Rejected { detail }) => Err(detail),
        _ => Err("invalid route".to_owned()),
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
    /// By square, the palette key of what the player remembers there.
    memory: BTreeMap<usize, char>,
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

/// The game's `c_brown`, which its ASCII map paints every remembered square in.
const REMEMBERED: Rgb = Rgb(97, 56, 28);
const HOSTILE: Rgb = Rgb(255, 90, 80);

impl Scene {
    fn index(&self, p: Pos) -> Option<usize> {
        ((0..self.size.x).contains(&p.x) && (0..self.size.y).contains(&p.y))
            .then(|| (p.y * self.size.x + p.x) as usize)
    }

    fn from_frame(mut frame: Frame, previous: Option<&Scene>) -> io::Result<Self> {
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
        let origin = v.origin;
        let index = move |at: [i32; 3]| {
            let offset = |axis: usize, len| {
                at[axis]
                    .checked_sub(origin[axis])
                    .filter(|d| (0..len).contains(d))
            };
            match (offset(0, size.x), offset(1, size.y)) {
                (Some(x), Some(y)) if at[2] == origin[2] => Ok((y * size.x + x) as usize),
                _ => Err(io::Error::other("invalid viewport position")),
            }
        };
        // A cell is reusable only at the same absolute position, with identical terrain,
        // actor, threat, palette and tile lookups. Rebuild player and dropped-item squares on both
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
        // Hidden and projected squares are dynamic too, so neither outlives its frame as a live one.
        let mut visible = vec![true; count];
        let mut memory = BTreeMap::new();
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
            let width = size.x as usize;
            let mut free = 0;
            for run in &vision.remembered {
                let start = usize::from(run.start);
                let end = start + run.tiles.chars().count();
                if start < free || end == start || end > count || start / width != (end - 1) / width
                {
                    return Err(io::Error::other("invalid remembered run"));
                }
                free = end;
                for (i, key) in (start..end).zip(run.tiles.chars()) {
                    if visible[i] {
                        return Err(io::Error::other("remembered square in sight"));
                    }
                    if !v.palette.contains_key(&key) {
                        return Err(io::Error::other("unknown glyph"));
                    }
                    memory.insert(i, key);
                }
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
        // The sidebar lists the frame's own items, so one on a hidden square leaves the frame.
        if let Some(inventory) = &mut frame.viewport.inventory {
            inventory.items.retain(|gear| {
                gear.ground
                    .is_none_or(|at| index(at).is_ok_and(|i| visible[i]))
            });
        }
        let v = &frame.viewport;
        let fallbacks = |key: &char| frame.tile_fallbacks.get(key).cloned().unwrap_or_default();
        let symbol = |key: &char| frame.tile_symbols.get(key).copied();
        // Every hidden square without a memory shares this cell and nothing is pushed onto it. Its glyph
        // is a space, since the ASCII map paints the default NUL as text.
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
                let recalled = memory.get(&here).copied();
                if !visible[here] && recalled.is_none() {
                    cells.push(blank.clone());
                    continue;
                }
                let abs = xy(v.origin)
                    + Pos {
                        x: x as i32,
                        y: y as i32,
                    };
                // Nothing live is drawn on a remembered square, so its key alone decides.
                if let Some(old) = previous
                    && let Some(i) = old.index(abs - xy(old.frame.viewport.origin))
                    && match recalled {
                        Some(key) => old.memory.get(&i) == Some(&key),
                        None => {
                            !dynamic[here]
                                && !old.dynamic[i]
                                && old.terrain[i] == ch
                                && old.actor_at[i]
                                    .map(|k| old.frame.sighting(&old.frame.viewport.actors[k]))
                                    == actor_at[here].map(|k| frame.sighting(&v.actors[k]))
                        }
                    }
                {
                    cells.push(old.cells[i].clone());
                    reused[here] = true;
                    continue;
                }
                // A memory replaces both the live terrain and what an opening there would show.
                let (ch, depth) = match (recalled, projected.get(&here)) {
                    (Some(key), _) => (key, 0),
                    (None, Some((p, depth))) => (p.glyph, *depth),
                    (None, None) => (ch, 0),
                };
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
                    remembered: recalled.is_some(),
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
                if cell.remembered {
                    cell.color = REMEMBERED;
                }
                cells.push(Arc::new(cell));
            }
        }
        let mut inventory = Items::default();
        let mut ground = Items::default();
        let mut outfit = vec![];
        for gear in v.inventory.iter().flat_map(|inv| &inv.items) {
            let item = &gear.item;
            let tile = gear.type_id.as_ref().unwrap_or(&item.id);
            let mut sprite = layer(tile, '*', Rgb(211, 156, 55));
            sprite.item = true;
            if let Some(at) = gear.ground {
                let cell = Arc::make_mut(&mut cells[index(at)?]);
                push(cell, sprite.clone(), &item.name);
                if !gear.can_take {
                    continue;
                }
            } else if item.worn {
                outfit.push(worn(tile));
                continue;
            }
            let list = if gear.can_take {
                &mut ground
            } else {
                &mut inventory
            };
            list.names.push(gear.row_name().to_owned());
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
            let (_, threat) = frame.sighting(actor);
            let (id, glyph, color) = match (threat, actor.role.as_str()) {
                (Some(threat), _) => (threat.sprite.as_str(), threat.symbol, HOSTILE),
                (None, "Npc") => ("npc_male", '@', Rgb(98, 190, 240)),
                (None, _) => ("mon_dog", 'd', Rgb(205, 125, 88)),
            };
            let mut sprite = layer(id, glyph, color);
            sprite.creature = true;
            let desc = match threat {
                Some(threat) => &threat.description,
                None => labels.get(&actor.role).unwrap_or(&actor.role),
            };
            push(cell, sprite, desc);
            cell.hostile = threat.is_some();
            if threat.is_none() && actor.role == "Npc" {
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
        // The engine's own words for a square seen through an opening replace the ids and labels above, but
        // not its words for a threat there.
        for (&i, (below, _)) in &projected {
            if visible[i] && !cells[i].hostile {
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
            memory,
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
    /// The answer to the question in `ExpGameModel::asked`.
    Route(Result<Vec<[i32; 3]>, String>),
}

/// The most requests on their way to the worker: one question for a route and one command after it.
const REQUESTS: usize = 2;

/// The route to the square clicked last, in absolute coordinates.
struct Preview {
    target: [i32; 3],
    /// From the first step to the target. Empty until the server answers.
    steps: Vec<[i32; 3]>,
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
    /// A click shows the route and a second one walks it. Otherwise the first click walks.
    pub(super) preview_route: bool,
    /// None while a command runs, so every answer about a route is about the shown frame.
    preview: Option<Preview>,
    /// The target the server is finding a route to. It may no longer be the previewed one.
    asked: Option<[i32; 3]>,
    /// The screens of the open menu, or nothing. They are built when it opens, which is only between commands,
    /// and no command is sent before it closes, so they always show the current frame's menu.
    menu: Vec<Screen>,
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
        let (tx, requests) = mpsc::sync_channel::<(Value, Waker)>(REQUESTS);
        let (events, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("exp-stdio".into())
            .spawn(move || {
                for (request, wake) in requests {
                    let reply = match request["op"] == "Route" {
                        true => server.route(request),
                        false => server.send(request),
                    };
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
        let mut model = Self {
            scene,
            tx,
            rx,
            wake: Arc::new(|| {}),
            busy: false,
            stopped: false,
            log,
            pending: Default::default(),
            preview_route: false,
            preview: None,
            asked: None,
            menu: Vec::new(),
        };
        model.announce_end();
        Ok(model)
    }

    /// Whether a click on the map shows the route first instead of walking at once.
    pub fn with_route_preview(mut self, on: bool) -> Self {
        self.preview_route = on;
        self
    }

    /// Drops the shown route for the one to `target`. A target still waiting for its route keeps waiting.
    fn plan(&mut self, target: [i32; 3]) {
        if self.busy || self.stopped || self.preview.as_ref().is_some_and(|p| p.target == target) {
            return;
        }
        let steps = Vec::new();
        self.preview = Some(Preview { target, steps });
        self.ask();
    }

    /// Asks for the previewed route. One question is out at a time, and its answer asks the next.
    fn ask(&mut self) {
        let Some(Preview { target, .. }) = self.preview else {
            return;
        };
        if self.asked.is_some() {
            return;
        }
        let request = json!({"op":"Route","target":target});
        match self.tx.try_send((request, self.wake.clone())) {
            Ok(()) => self.asked = Some(target),
            Err(_) => self.preview = None,
        }
    }

    /// Takes the answer to the last question, unless the preview is gone or has another target by now.
    fn planned(&mut self, route: Result<Vec<[i32; 3]>, String>) {
        let asked = self.asked.take();
        let Some(preview) = self.preview.as_mut().filter(|p| Some(p.target) == asked) else {
            self.ask();
            return;
        };
        match route {
            Ok(steps) if !steps.is_empty() => preview.steps = steps,
            Ok(_) => self.preview = None,
            Err(error) => {
                self.preview = None;
                self.say(error);
            }
        }
    }

    fn binding(&self, key: &str) -> Option<&Binding> {
        let mut bindings = self.scene.frame.bindings.iter();
        bindings.find(|b| b.keys.iter().any(|k| k == key))
    }

    /// The menu that the binding with this id opens, and the id of its screen. That is no command, and a
    /// binding with a command of its own opens none.
    fn opened_by(&self, id: &str) -> Option<(&str, &choices::Choices)> {
        let frame = &self.scene.frame;
        if let Some((key, menu)) = frame.menus.get_key_value(id) {
            return (!frame
                .bindings
                .iter()
                .any(|b| b.id == id && b.action.is_some()))
            .then_some((key, menu));
        }
        let (screen, menu) = match id {
            "open_movement" => (choices::MOVEMENT, &frame.movement),
            "eat" => (choices::CONSUME, &frame.consume),
            _ => return None,
        };
        let mut bindings = frame.bindings.iter();
        let direct = bindings.any(|b| b.id == id && b.action.is_some());
        menu.as_ref().filter(|_| !direct).map(|menu| (screen, menu))
    }

    /// The choices of the open menu.
    fn open_choices(&self) -> Option<&choices::Choices> {
        match self.menu.last()?.screen_id.as_str() {
            choices::MOVEMENT => self.scene.frame.movement.as_ref(),
            choices::CONSUME => self.scene.frame.consume.as_ref(),
            choices::GAME_OVER => self.scene.frame.game_over.as_ref(),
            key => self.scene.frame.menus.get(key),
        }
    }

    /// Opens the menu of a frame whose game is over. What was still to be done in that game is dropped.
    fn announce_end(&mut self) {
        let Some(end) = &self.scene.frame.game_over else {
            return;
        };
        self.pending.clear();
        self.preview = None;
        match end.screens(choices::GAME_OVER) {
            Ok(menu) => self.menu = menu,
            Err(e) => self.say(e.to_string()),
        }
    }

    /// Whether a key waiting for the command in flight opens a menu, so a later one may be for the menu.
    fn menu_queued(&self) -> bool {
        let mut waiting = self.pending.iter().filter_map(|key| self.binding(key));
        waiting.any(|b| self.opened_by(&b.id).is_some())
    }

    fn submit(&mut self, action: Value) -> bool {
        if !self.menu.is_empty() {
            return false;
        }
        // Whatever the command does, the route was found before it.
        self.preview = None;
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
        if !self.busy && self.asked.is_none() {
            return;
        }
        let update = match self.rx.try_recv() {
            Ok(u) => u,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(e) => Err(io::Error::other(e)),
        };
        let busy = std::mem::take(&mut self.busy);
        match update {
            Ok(Update::Route(route)) => {
                self.busy = busy;
                self.planned(route);
                // The answer to a command sent after the question may have come with the same wake.
                return self.poll();
            }
            Ok(Update::Rejected(error)) => self.say(error),
            Ok(Update::Scene(scene)) => {
                self.scene = scene;
                self.log.clear();
                self.announce_end();
            }
            Err(e) => {
                self.stopped = true;
                self.preview = None;
                self.asked = None;
                self.menu.clear();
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
        if !self.menu.is_empty() {
            // Typed in the frame that opened the menu, or queued after its opener. The dialog takes all others.
            // A key the menu has no use for is dropped, whatever it is bound to on the map.
            let id = match key {
                "ESC" => Some(choices::CANCEL),
                _ => self.open_choices().and_then(|c| c.entry_for_key(key)),
            };
            if let Some(id) = id.map(str::to_owned) {
                let _ = self.invoke_affordance(&id, InvokeArgs::default());
            }
            return true;
        }
        if self.busy && (self.key_bound(key) || self.menu_queued()) {
            // Resolve deadlines and revisions against the next committed frame. A key pressed after the one
            // that restarts a finished game is not meant for the new one.
            if self.scene.frame.game_over.is_none() && self.pending.len() < 32 {
                self.pending.push_back(key.to_owned());
            }
            return true;
        }
        let Some(b) = self.binding(key) else {
            return false;
        };
        self.invoke_action(&b.id.clone())
    }
    fn key_bound(&self, key: &str) -> bool {
        self.binding(key).is_some()
    }
    fn local_action(&self, id: &str) -> bool {
        self.scene
            .frame
            .bindings
            .iter()
            .any(|b| b.id == id && b.action.is_none() && self.opened_by(id).is_none())
    }
    fn invoke_action(&mut self, id: &str) -> bool {
        if let Some((screen, choices)) = self.opened_by(id) {
            if self.busy || self.stopped {
                return false;
            }
            match choices.screens(screen) {
                Ok(menu) => self.menu = menu,
                Err(e) => self.say(e.to_string()),
            }
            return !self.menu.is_empty();
        }
        self.scene
            .frame
            .bindings
            .iter()
            .find(|b| b.id == id)
            .and_then(|b| b.action.clone())
            .is_some_and(|a| self.submit(a))
    }
    fn screens(&self) -> &[Screen] {
        &self.menu
    }
    fn invoke_affordance(&mut self, id: &str, args: InvokeArgs) -> Result<(), InvokeError> {
        if self.menu.is_empty() {
            return Err(InvokeError::NoScreen);
        }
        // A key names the entry itself, a click or Return its row.
        let id = args.row.as_deref().unwrap_or(id);
        let action = self.open_choices().and_then(|c| c.action(id)).cloned();
        if action.is_none() && id != choices::CANCEL {
            return Err(InvokeError::Unknown(id.to_owned()));
        }
        self.menu.clear();
        // A click closes the menu after it was drawn.
        (self.wake)();
        if let Some(action) = action
            && !self.submit(action)
        {
            return Err(InvokeError::Busy);
        }
        Ok(())
    }
    fn aim(&mut self, _at: Pos, click: bool) -> bool {
        // A click during a command is ignored here, so the map keeps marking the square already sent.
        click && self.busy
    }
    fn travel(&mut self, at: Pos) {
        if !self.menu.is_empty() || self.scene.index(at).is_none() {
            return;
        }
        // The frame's origin is absolute and may be negative. The view shows its level only.
        let Pos { x, y } = self.origin() + at;
        let target = [x, y, self.scene.frame.viewport.origin[2]];
        let shown = |p: &Preview| p.target == target && !p.steps.is_empty();
        if self.preview_route && !self.preview.as_ref().is_some_and(shown) {
            self.plan(target);
            return;
        }
        self.submit(json!({"kind":"Travel","target":target}));
    }
    fn route(&self) -> Vec<Pos> {
        // A detour may leave the view or its level. Those steps have no square to mark.
        let [left, top, level] = self.scene.frame.viewport.origin;
        let steps = self.preview.iter().flat_map(|p| &p.steps);
        steps
            .filter(|[_, _, z]| *z == level)
            .filter_map(|[x, y, _]| {
                let (x, y) = (x.checked_sub(left)?, y.checked_sub(top)?);
                Some(Pos { x, y })
            })
            .filter(|at| self.scene.index(*at).is_some())
            .collect()
    }
    fn tile_actions(&mut self, _at: Pos) -> Option<Vec<TileAction>> {
        // The server lists no actions, so the right click opens no menu and only clears the preview. The map
        // has read the route of this frame by then. Under an open menu it does nothing.
        if self.menu.is_empty() && self.preview.take().is_some() {
            (self.wake)();
        }
        Some(Vec::new())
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
    use bn_client_egui::protocol::Component;

    /// A wire frame of one row: a grate `A` over soil `B`, soil alone, and the player on floor `C`.
    /// The fields of `extra` are added or replace these.
    fn frame(extra: Value) -> Frame {
        serde_json::from_str(&desktop(extra).to_string()).unwrap()
    }

    fn desktop(extra: Value) -> Value {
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
        wire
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

    /// A dog on the grate and a resident on the soil, with these threats among them.
    fn met(threats: Value) -> Value {
        let mut extra = mapped();
        extra["viewport"] = json!({"origin":[0, 0, 0],"rows":["ABC"],"inventory":null,
            "palette":{"A":"t_grate","B":"t_soil","C":"t_floor"},
            "actors":[{"id":2,"role":"Dog","position":[0, 0, 0]},
                {"id":3,"role":"Npc","position":[1, 0, 0]}]});
        extra["threats"] = threats;
        extra
    }

    fn zombie(description: &str) -> Value {
        json!({"sprite":"mon_zombie","symbol":"Z","description":description})
    }

    #[test]
    fn a_threat_has_the_look_and_words_of_the_engine() {
        let mut older = met(Value::Null);
        older.as_object_mut().unwrap().remove("threats");
        let plain = scene(older, None);
        assert!(plain.cells.iter().all(|c| !c.hostile));
        assert_eq!(plain.cells, scene(met(json!({})), None).cells);

        let threatened = scene(met(json!({"2":zombie("zombie  65/80 HP")})), None);
        let cell = &threatened.cells[0];
        assert_eq!((cell.glyph, cell.id.as_str()), ('Z', "mon_zombie"));
        assert_eq!(cell.desc, "zombie  65/80 HP");
        assert!(cell.hostile && cell.color == HOSTILE);
        let sprite = cell.layers.last().unwrap();
        assert!(sprite.creature && sprite.id == "mon_zombie");
        assert_eq!(threatened.cells[1..], plain.cells[1..], "the others");

        // No clothes of a resident are drawn over the sprite.
        let threatened = scene(met(json!({"3":zombie("zombie")})), None);
        let ids: Vec<_> = threatened.cells[1].layers.iter().map(|l| &l.id).collect();
        assert_eq!(ids, ["t_soil", "mon_zombie"]);
    }

    #[test]
    fn a_still_threat_is_redrawn_when_its_facts_change() {
        let mut old = scene(met(json!({})), None);
        let hurt = || json!({"2":zombie("zombie  10/80 HP")});
        let mut other = hurt();
        other["2"]["sprite"] = json!("mon_zombie_fat");
        for (n, (threats, shared)) in [
            (json!({"2":zombie("zombie  65/80 HP")}), false),
            (hurt(), false),
            (hurt(), true),
            (other, false),
            (json!({}), false),
        ]
        .into_iter()
        .enumerate()
        {
            let next = scene(met(threats.clone()), Some(&old));
            assert_eq!(next.cells, scene(met(threats), None).cells, "frame {n}");
            let same = |i: usize| Arc::ptr_eq(&old.cells[i], &next.cells[i]);
            assert_eq!((same(0), same(1)), (shared, true), "frame {n}");
            old = next;
        }
    }

    #[test]
    fn a_threat_shows_only_in_sight() {
        let mut extra = met(json!({"2":zombie("zombie"),"4":zombie("zombie  9/80 HP")}));
        extra["viewport"]["actors"].as_array_mut().unwrap().pop();
        extra["vision"] = json!({"visible":["011"],"below":[lower()]});
        let seen = scene(extra.clone(), None);
        let hidden = &seen.cells[0];
        assert!(hidden.layers.is_empty() && hidden.desc.is_empty() && !hidden.hostile);
        let below = &seen.cells[1];
        assert_eq!((below.glyph, below.depth, below.hostile), ('Z', 2, true));
        assert_eq!(below.desc, "zombie  9/80 HP");

        extra["vision"]["visible"] = json!(["001"]);
        let gone = scene(extra, Some(&seen));
        assert!(gone.cells[1].layers.is_empty() && !gone.cells[1].hostile);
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

    fn run(start: u16, tiles: &str) -> Value {
        json!({"start":start,"tiles":tiles})
    }

    /// A frame of two rows of five squares, with a shelf `é` on soil among the lookups.
    fn wide(rows: [&str; 2]) -> Value {
        json!({
            "position":[0, 0, 0],
            "viewport":{"origin":[0, 0, 0],"rows":rows,"actors":[],"inventory":null,
                "palette":{"A":"t_grate","B":"t_soil","C":"t_floor","é":"f_shelf","M":"t_moss",
                    "_":"t_pavement"}},
            "terrain_below":{"A":"B","é":"B"},
            "tile_fallbacks":{"é":["f_rack"],"B":["t_dirt"]},
            "tile_symbols":{"é":"{","B":"."}
        })
    }

    /// The squares 2, 3, 4, 5 and 8 of `wide` are hidden.
    fn recalled(remembered: Value) -> Value {
        let mut extra = wide(["AB???", "?AB?C"]);
        extra["vision"] = json!({"visible":["11000", "01101"],"below":[],"remembered":remembered});
        extra
    }

    #[test]
    fn remembered_squares_draw_their_memory_and_nothing_live() {
        let mut extra = recalled(json!([run(2, "éM"), run(8, "_")]));
        // The player, a dog, an item and an opening all lie on remembered squares.
        extra["position"] = json!([2, 0, 0]);
        extra["viewport"]["actors"] = json!([{"id":1,"role":"Dog","position":[2, 0, 0]}]);
        extra["viewport"]["inventory"] = json!({"items":[{"ground":[3, 0, 0],"can_take":false,
            "item":{"id":"rock","name":"rock","worn":false,"mass_g":1}}]});
        extra["vision"]["below"] = json!([{"position":[3, 1, -2],"glyph":"A",
            "description":"a grate far below","actor":{"id":4,"role":"Npc","position":[3, 1, -2]}}]);
        let recalled = scene(extra, None);

        let shelf = &recalled.cells[2];
        assert_eq!((shelf.glyph, shelf.desc.as_str()), ('{', "f_shelf"));
        let ids: Vec<_> = shelf.layers.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["t_soil", "f_shelf"]);
        assert_eq!(shelf.layers[0].fallbacks, ["t_dirt"]);
        assert_eq!(shelf.layers[1].fallbacks, ["f_rack"]);

        // Apart from the mark and the ASCII colour, a memory has the layers of the terrain in plain sight.
        let plain = scene(wide(["ABéMC", "CAB_C"]), None);
        for i in [2, 3, 8] {
            let expected = Cell {
                remembered: true,
                color: Rgb(97, 56, 28),
                ..(*plain.cells[i]).clone()
            };
            assert_eq!(*recalled.cells[i], expected, "cell {i}");
        }
        for i in [1, 6, 7, 9] {
            assert_eq!(recalled.cells[i], plain.cells[i], "cell {i}");
        }
        let blank = Cell {
            glyph: ' ',
            ..Cell::default()
        };
        for i in [4, 5] {
            assert_eq!(*recalled.cells[i], blank, "cell {i}");
        }
    }

    #[test]
    fn a_memory_lasts_only_as_long_as_its_frame() {
        let hidden = |row: &str, remembered: Value| {
            let mut extra = seen("101", json!([]));
            extra["viewport"] = json!({"origin":[0, 0, 0],"rows":[row],"actors":[],
                "inventory":null,"palette":{"A":"t_grate","B":"t_soil","C":"t_floor"}});
            extra["vision"]["remembered"] = remembered;
            extra
        };
        // Each frame follows the one before it. What the second square shows, and whether from memory:
        let frames = [
            (hidden("ABC", json!([run(1, "B")])), "t_soil", true),
            (hidden("ABC", json!([run(1, "A")])), "t_grate", true),
            (hidden("ACC", json!([run(1, "A")])), "t_grate", true),
            (hidden("ACC", json!([])), "", false),
            (hidden("ABC", json!([run(1, "B")])), "t_soil", true),
            (seen("111", json!([])), "t_soil", false),
            (hidden("ABC", json!([run(1, "A")])), "t_grate", true),
            (seen("111", json!([lower()])), "npc_male", false),
            (hidden("ABC", json!([run(1, "A")])), "t_grate", true),
            (mapped(), "t_soil", false),
        ];
        let mut old = scene(mapped(), None);
        for (n, (extra, id, remembered)) in frames.into_iter().enumerate() {
            let next = scene(extra.clone(), Some(&old));
            assert!(Arc::ptr_eq(&old.cells[0], &next.cells[0]), "frame {n}");
            assert_eq!(next.cells, scene(extra, None).cells, "frame {n}");
            let cell = &next.cells[1];
            assert_eq!((cell.id.as_str(), cell.remembered), (id, remembered), "{n}");
            // Only the third frame repeats a memory, over other live terrain.
            assert_eq!(Arc::ptr_eq(&old.cells[1], cell), n == 2, "frame {n}");
            old = next;
        }
    }

    #[test]
    fn a_memory_is_shared_until_its_lookups_change() {
        let base = || recalled(json!([run(2, "éM"), run(8, "_")]));
        let old = scene(base(), None);
        // Other live terrain, an actor, an item and an opening come to lie behind the memories.
        let mut behind = base();
        behind["viewport"]["rows"] = json!(["ABCCC", "CABAC"]);
        behind["viewport"]["actors"] = json!([{"id":1,"role":"Dog","position":[2, 0, 0]}]);
        behind["viewport"]["inventory"] = json!({"items":[{"ground":[3, 0, 0],"can_take":true,
            "item":{"id":"rock","name":"rock","worn":false,"mass_g":1}}]});
        behind["vision"]["below"] = json!([{"position":[3, 1, -2],"glyph":"A",
            "description":"a grate far below","actor":null}]);
        let next = scene(behind, Some(&old));
        for i in [2, 3, 8] {
            assert!(Arc::ptr_eq(&old.cells[i], &next.cells[i]), "cell {i}");
        }

        for (key, value) in [
            ("tile_fallbacks", json!({"é":["f_case"],"B":["t_dirt"]})),
            ("tile_fallbacks", json!({"é":["f_rack"],"B":["t_mud"]})),
            ("tile_symbols", json!({"é":"[","B":"."})),
            ("tile_symbols", json!({"é":"{","B":","})),
            ("terrain_below", json!({"é":"C"})),
            ("terrain_below", json!({})),
        ] {
            let mut extra = base();
            extra[key] = value;
            let next = scene(extra.clone(), Some(&old));
            assert_ne!(old.cells[2], next.cells[2], "{extra}");
            assert_eq!(next.cells, scene(extra.clone(), None).cells, "{extra}");
        }
        let mut renamed = base();
        renamed["viewport"]["palette"]["é"] = json!("f_crate");
        assert_eq!(scene(renamed, Some(&old)).cells[2].id, "f_crate");
        // A rewind starts an epoch, which shares nothing with the one it leaves.
        let mut rewound = base();
        rewound["epoch"] = json!(2);
        let rewound = scene(rewound, Some(&old));
        assert!(!Arc::ptr_eq(&old.cells[2], &rewound.cells[2]));
        assert_eq!(old.cells, rewound.cells);
    }

    #[test]
    fn items_on_hidden_squares_are_not_listed() {
        let item = |id: &str, ground: Value, can_take: bool| {
            json!({"ground":ground,"can_take":can_take,
                "item":{"id":id,"name":id,"worn":false,"mass_g":1}})
        };
        let mut extra = recalled(json!([run(2, "é")]));
        extra["viewport"]["inventory"] = json!({"items":[
            item("on_memory", json!([2, 0, 0]), true),
            item("on_unknown", json!([4, 0, 0]), true),
            item("in_sight", json!([1, 0, 0]), true),
            item("out_of_reach", json!([2, 1, 0]), false),
            item("carried", Value::Null, false),
        ]});
        let shown = scene(extra.clone(), None);
        // The sidebar reads the frame's items, the item windows the two lists.
        let items = |scene: &Scene| -> Vec<String> {
            let inventory = scene.frame.viewport.inventory.as_ref().unwrap();
            inventory.items.iter().map(|g| g.item.id.clone()).collect()
        };
        assert_eq!(items(&shown), ["in_sight", "out_of_reach", "carried"]);
        assert_eq!(shown.ground.ids, ["in_sight"]);
        assert_eq!(shown.inventory.ids, ["carried"]);
        assert_eq!(shown.cells[1].id, "in_sight");
        assert_eq!(shown.cells[7].id, "out_of_reach");
        assert_eq!(shown.cells[2].id, "f_shelf");
        assert!(shown.cells[4].layers.is_empty());

        // Without vision every square shows, and so does every item.
        extra["viewport"]["rows"] = json!(["ABCCC", "CABCC"]);
        extra["vision"] = Value::Null;
        let open = scene(extra, None);
        assert_eq!(items(&open).len(), 5);
        assert_eq!(open.ground.ids, ["on_memory", "on_unknown", "in_sight"]);
    }

    /// `frame` with these inventory entries.
    pub(super) fn stocked(items: &[Value]) -> Value {
        json!({"viewport":{"origin":[0, 0, 0],"rows":["ABC"],"actors":[],
            "inventory":{"items":items},
            "palette":{"A":"t_grate","B":"t_soil","C":"t_floor"}}})
    }

    /// A rock within reach at `ground`, or a carried one.
    fn rock(id: &str, ground: Option<[i32; 3]>) -> Value {
        json!({"item":{"id":id,"name":"Rock","mass_g":400,"worn":false},
            "type_id":"rock","ground":ground,"can_take":ground.is_some()})
    }

    const SOIL: Option<[i32; 3]> = Some([1, 0, 0]);

    /// Rocks `stone-1` to `stone-7`. The first two of the four within reach have a pickup label. So do
    /// the last three, which cannot be picked up: one out of reach, one carried and one worn.
    pub(super) fn labelled() -> Vec<Value> {
        let label = |mut gear: Value, label: Value| {
            gear["pickup_label"] = label;
            gear
        };
        let mut distant = rock("stone-5", Some([0, 0, 0]));
        distant["can_take"] = json!(false);
        let mut worn = rock("stone-7", None);
        worn["item"]["worn"] = json!(true);
        vec![
            label(rock("stone-1", SOIL), json!("[NE] Rock")),
            label(rock("stone-2", SOIL), json!("[S] Rock")),
            rock("stone-3", SOIL),
            label(rock("stone-4", SOIL), Value::Null),
            label(distant, json!("unused")),
            label(rock("stone-6", None), json!("unused")),
            label(worn, json!("unused")),
        ]
    }

    fn layer_ids(cell: &Cell) -> Vec<&str> {
        cell.layers.iter().map(|l| l.id.as_str()).collect()
    }

    #[test]
    fn pickup_labels_name_only_the_rows_within_reach() {
        let mut items = labelled();
        let shown = scene(stocked(&items), None);
        assert_eq!(
            shown.ground.names,
            ["[NE] Rock", "[S] Rock", "Rock", "Rock"]
        );
        assert_eq!(
            shown.ground.ids,
            ["stone-1", "stone-2", "stone-3", "stone-4"]
        );
        assert_eq!(shown.inventory.names, ["Rock"]);
        assert_eq!(shown.inventory.ids, ["stone-6"]);

        // The map, the sprites and the ids are those of a frame without labels.
        for gear in &mut items {
            gear.as_object_mut().unwrap().remove("pickup_label");
        }
        let plain = scene(stocked(&items), None);
        assert_eq!(plain.ground.names, ["Rock"; 4]);
        assert_eq!(plain.ground.ids, shown.ground.ids);
        assert_eq!(plain.ground.cells, shown.ground.cells);
        assert_eq!(plain.cells, shown.cells);
        assert_eq!(shown.cells[1].desc, "Rock");
    }

    #[test]
    fn items_of_one_type_are_moved_by_their_own_ids() {
        let stones = [rock("stone-1", SOIL), rock("stone-2", SOIL)];
        let mut bench = Bench::new(false);
        bench.model.scene = Arc::new(scene(stocked(&stones), None));
        let square = bench.model.cell(Pos { x: 1, y: 0 });
        assert_eq!(layer_ids(&square), ["t_soil", "rock", "rock"]);
        assert_eq!(bench.model.ground(), ["Rock", "Rock"]);
        assert_eq!(bench.model.ground_ids(), ["stone-1", "stone-2"]);
        for cell in bench.model.ground_cells() {
            assert_eq!(layer_ids(cell), ["rock"]);
        }

        // A refused command leaves both where they are, and the same one can be asked for again.
        let take = submitted(1, json!({"kind":"TakeItem","id":"stone-2"}));
        let second = bench.model.item_ids(ItemListId::Ground, 1..2).remove(0);
        bench.model.pick_up(&second);
        assert_eq!(bench.sent(), [take.clone()]);
        bench.answer(Update::Rejected("no".to_owned()));
        assert_eq!(bench.model.ground_ids(), ["stone-1", "stone-2"]);
        bench.model.pick_up(&second);
        assert_eq!(bench.sent(), [take]);

        let taken = stocked(&[rock("stone-1", SOIL), rock("stone-2", None)]);
        let taken = scene(taken, Some(&bench.model.scene));
        bench.answer(Update::Scene(Arc::new(taken)));
        assert_eq!(bench.model.ground_ids(), ["stone-1"]);
        assert_eq!(bench.model.inventory_ids(), ["stone-2"]);
        assert_eq!(layer_ids(&bench.model.inventory_cells()[0]), ["rock"]);
        let carried = bench.model.inventory_ids().remove(0);
        bench.model.drop_item(&carried);
        let drop = submitted(1, json!({"kind":"DropItem","id":"stone-2"}));
        assert_eq!(bench.sent(), [drop]);
    }

    #[test]
    fn items_without_a_type_are_drawn_by_their_own_ids() {
        let mut absent = rock("absent", SOIL);
        absent.as_object_mut().unwrap().remove("type_id");
        let mut null = rock("null", None);
        null["type_id"] = Value::Null;
        let worn = |id: &str, type_id: Value| {
            let mut gear = rock(id, None);
            gear["item"]["worn"] = json!(true);
            gear["type_id"] = type_id;
            gear
        };
        let items = [
            absent,
            null,
            worn("coat-1", json!("jacket")),
            worn("boots", Value::Null),
        ];
        let scene = scene(stocked(&items), None);
        assert_eq!(layer_ids(&scene.cells[1]), ["t_soil", "absent"]);
        assert_eq!(layer_ids(&scene.ground.cells[0]), ["absent"]);
        assert_eq!(layer_ids(&scene.inventory.cells[0]), ["null"]);
        assert_eq!(scene.inventory.ids, ["null"]);
        let outfit = &scene.cells[2].layers[2..];
        let drawn = outfit.iter().map(|l| (l.id.as_str(), l.fallbacks.concat()));
        assert_eq!(
            drawn.collect::<Vec<_>>(),
            [
                ("overlay_male_worn_jacket", "overlay_worn_jacket".to_owned()),
                ("overlay_male_worn_boots", "overlay_worn_boots".to_owned()),
            ]
        );
    }

    #[test]
    fn item_sprites_never_outlive_their_frame() {
        let mut pebble = rock("stone-1", SOIL);
        pebble["type_id"] = json!("pebble");
        let mut untyped = pebble.clone();
        untyped["type_id"] = Value::Null;
        // Each frame follows the one before it. Only the last two are alike on the item's square.
        let frames = [
            (vec![rock("stone-1", SOIL)], vec!["t_soil", "rock"]),
            (vec![pebble], vec!["t_soil", "pebble"]),
            (vec![untyped], vec!["t_soil", "stone-1"]),
            (vec![rock("stone-1", None)], vec!["t_soil"]),
            (vec![], vec!["t_soil"]),
        ];
        let mut old = scene(stocked(&[]), None);
        for (n, (items, drawn)) in frames.into_iter().enumerate() {
            let next = scene(stocked(&items), Some(&old));
            assert_eq!(layer_ids(&next.cells[1]), drawn, "frame {n}");
            assert_eq!(next.cells, scene(stocked(&items), None).cells, "frame {n}");
            assert!(Arc::ptr_eq(&old.cells[0], &next.cells[0]), "frame {n}");
            let shared = Arc::ptr_eq(&old.cells[1], &next.cells[1]);
            assert_eq!(shared, n == 4, "frame {n}");
            old = next;
        }
    }

    #[test]
    fn a_moved_view_shares_a_memory_only_at_its_own_square() {
        let moved = |mask: &str, remembered: Value| {
            let mut extra = seen(mask, json!([]));
            extra["viewport"]["origin"] = json!([1, 0, 0]);
            extra["viewport"]["rows"] = json!(["BCC"]);
            extra["viewport"]["actors"] = json!([]);
            extra["viewport"]["palette"] = json!({"A":"t_grate","B":"t_soil","C":"t_floor"});
            extra["vision"]["remembered"] = remembered;
            extra
        };
        let mut before = seen("101", json!([]));
        before["vision"]["remembered"] = json!([run(1, "A")]);
        let before = scene(before, None);
        for (extra, id) in [
            (moved("111", json!([])), "t_soil"),
            (moved("011", json!([])), ""),
            (moved("011", json!([run(0, "C")])), "t_floor"),
            (moved("001", json!([run(0, "AA")])), "t_grate"),
        ] {
            let next = scene(extra.clone(), Some(&before));
            assert_eq!(next.cells[0].id, id);
            let shared = Arc::ptr_eq(&before.cells[1], &next.cells[0]);
            assert_eq!(shared, id == "t_grate", "{id}");
            assert!(!Arc::ptr_eq(&before.cells[1], &next.cells[1]), "{id}");
            assert_eq!(next.cells, scene(extra, None).cells, "{id}");
        }
    }

    #[test]
    fn malformed_memory_is_an_error() {
        let error =
            |remembered: &Value| Scene::from_frame(frame(recalled(remembered.clone())), None).err();
        for good in [
            json!([]),
            json!([run(2, "éM"), run(8, "_")]),
            json!([run(2, "é"), run(3, "MM"), run(5, "M")]),
        ] {
            assert!(error(&good).is_none(), "{good}");
        }
        for bad in [
            json!([run(2, "")]),
            json!([run(4, "MM")]),
            json!([run(8, "MMM")]),
            json!([run(10, "M")]),
            json!([run(u16::MAX, "M")]),
            json!([run(8, "M"), run(2, "M")]),
            json!([run(2, "MM"), run(3, "M")]),
            json!([run(2, "M"), run(2, "M")]),
            json!([run(0, "A")]),
            json!([run(1, "MM")]),
            json!([run(2, "MZ")]),
        ] {
            assert!(error(&bad).is_some(), "{bad}");
        }
        for start in [json!(-1), json!(65536), json!(1.5), Value::Null] {
            let wire = json!({"start":start,"tiles":"M"});
            assert!(serde_json::from_value::<Run>(wire).is_err(), "{start}");
        }
    }

    /// A model whose worker is the test. The view's corner is at (5, -3, -1), the player two squares east.
    struct Bench {
        model: ExpGameModel,
        requests: mpsc::Receiver<(Value, Waker)>,
        replies: mpsc::Sender<io::Result<Update>>,
    }

    const NEAR: Pos = Pos { x: 1, y: 0 };
    const FAR: Pos = Pos { x: 0, y: 0 };

    impl Bench {
        fn new(preview_route: bool) -> Self {
            let (tx, requests) = mpsc::sync_channel(REQUESTS);
            let (replies, rx) = mpsc::channel();
            let model = ExpGameModel {
                scene: Self::view(1),
                tx,
                rx,
                wake: Arc::new(|| {}),
                busy: false,
                stopped: false,
                log: Vec::new(),
                pending: Default::default(),
                preview_route,
                preview: None,
                asked: None,
                menu: Vec::new(),
            };
            Self {
                model,
                requests,
                replies,
            }
        }

        fn wire(revision: u64) -> Value {
            json!({"revision":revision,"position":[7, -3, -1],
                "viewport":{"origin":[5, -3, -1],"rows":["ABC"],"actors":[],"inventory":null,
                    "palette":{"A":"t_grate","B":"t_soil","C":"t_floor"}},
                "bindings":[{"id":"RIGHT","name":"East","keys":["l"],
                    "action":{"kind":"Move","delta":[1, 0, 0]}}]})
        }

        fn view(revision: u64) -> Arc<Scene> {
            Arc::new(scene(Self::wire(revision), None))
        }

        /// The same view with both menus. The map binds `c` too, for something else.
        fn offering(revision: u64) -> Arc<Scene> {
            let mut extra = Self::wire(revision);
            extra["bindings"].as_array_mut().unwrap().extend([
                json!({"id":"close","name":"Close","keys":["c"],"action":{"kind":"Close"}}),
                json!({"id":"open_movement","name":"Movement Mode Menu","keys":["\""],"action":null}),
                json!({"id":"eat","name":"Consume item","keys":["E"],"action":null}),
            ]);
            extra["consume"] = meals();
            extra["movement"] = json!({"prompt":"Change to which movement mode?","selected":"walk",
                "entries":[
                    {"id":"run","name":"Run","keys":["r"],"action":set("Run")},
                    {"id":"walk","name":"Walk","keys":["w"],"action":set("Walk")},
                    {"id":"crouch","name":"Crouch","keys":["c"],"action":set("Crouch")},
                    {"id":"prone","name":"Prone","keys":["p"],"action":set("Prone")},
                    {"id":"cycle_move","name":"Cycle move mode","keys":["\""],"action":cycle()}]});
            Arc::new(scene(extra, None))
        }

        /// The same view after the game is lost.
        fn over(revision: u64) -> Value {
            let mut extra = Self::wire(revision);
            let keys = ["r", "R"];
            extra["bindings"] =
                json!([{"id":"restart","name":"Play again","keys":keys,"action":restart()}]);
            extra["game_over"] = json!({"prompt":"You died.  2 kills","selected":"restart",
                "entries":[{"id":"restart","name":"Play again","keys":keys,"action":restart()}]});
            extra
        }

        fn ended(revision: u64) -> Arc<Scene> {
            Arc::new(scene(Self::over(revision), None))
        }

        /// A bench whose player dies of the first step.
        fn dying() -> Self {
            let mut bench = Self::new(true);
            assert!(bench.model.press("l"));
            assert_eq!(bench.sent(), [step(1)]);
            bench.answer(Update::Scene(Self::ended(2)));
            assert!(bench.model.ending() && !bench.model.busy());
            bench
        }

        /// A bench whose frame has both menus.
        fn with_menu() -> Self {
            let mut bench = Self::new(true);
            bench.model.scene = Self::offering(1);
            bench
        }

        /// Presses the opener, which sends nothing.
        fn open_menu(&mut self) {
            assert!(self.model.press("\""));
            assert_eq!(self.model.screens().len(), 2);
            assert!(!self.model.busy() && self.sent().is_empty());
        }

        /// What the worker was sent since the last call.
        fn sent(&self) -> Vec<Value> {
            let requests = self.requests.try_iter();
            requests.map(|(request, _)| request).collect()
        }

        fn reply(&self, update: Update) {
            assert!(self.replies.send(Ok(update)).is_ok());
        }

        fn answer(&mut self, update: Update) {
            self.reply(update);
            self.model.poll();
        }

        /// Clicks `at` and shows a route of that one step.
        fn preview(&mut self, at: Pos) {
            self.model.travel(at);
            assert_eq!(self.sent(), [question(at)]);
            self.answer(straight(at));
            assert_eq!(self.model.route(), [at]);
        }
    }

    fn absolute(at: Pos) -> [i32; 3] {
        [at.x + 5, at.y - 3, -1]
    }

    fn question(at: Pos) -> Value {
        json!({"op":"Route","target":absolute(at)})
    }

    fn straight(at: Pos) -> Update {
        Update::Route(Ok(vec![absolute(at)]))
    }

    fn submitted(revision: u64, action: Value) -> Value {
        json!({"op":"Submit","session":"tiles","actor":"player","epoch":1,
            "expect_revision":revision,"action":action})
    }

    fn walk(revision: u64, at: Pos) -> Value {
        submitted(revision, json!({"kind":"Travel","target":absolute(at)}))
    }

    fn step(revision: u64) -> Value {
        submitted(revision, json!({"kind":"Move","delta":[1, 0, 0]}))
    }

    #[test]
    fn without_previews_the_first_click_walks() {
        let mut bench = Bench::new(false);
        bench.model.travel(NEAR);
        assert!(bench.model.busy());
        assert_eq!(bench.sent(), [walk(1, NEAR)]);
        assert_eq!(bench.model.tile_actions(NEAR), Some(vec![]));
        bench.answer(Update::Scene(Bench::view(2)));
        bench.model.travel(NEAR);
        assert_eq!(bench.sent(), [walk(2, NEAR)]);
    }

    #[test]
    fn the_first_click_shows_the_route_and_the_second_walks_it() {
        let mut bench = Bench::new(true);
        bench.model.travel(NEAR);
        assert!(!bench.model.busy() && bench.model.route().is_empty());
        // Nothing is shown yet, so another click has nothing to confirm and asks nothing new.
        bench.model.travel(NEAR);
        assert_eq!(bench.sent(), [question(NEAR)]);
        bench.answer(straight(NEAR));
        assert_eq!(bench.model.route(), [NEAR]);
        assert!(!bench.model.busy() && bench.sent().is_empty());

        bench.model.travel(NEAR);
        assert!(bench.model.busy() && bench.model.route().is_empty());
        assert_eq!(bench.sent(), [walk(1, NEAR)]);
        bench.answer(Update::Scene(Bench::view(2)));
        assert!(!bench.model.busy());
        bench.preview(NEAR);
        bench.model.travel(NEAR);
        assert_eq!(bench.sent(), [walk(2, NEAR)]);
        // The refused route is as gone as a walked one.
        bench.answer(Update::Rejected("No way through.".into()));
        assert_eq!(bench.model.messages(), ["No way through."]);
        bench.preview(NEAR);
    }

    #[test]
    fn another_square_replaces_the_preview() {
        let mut bench = Bench::new(true);
        bench.preview(NEAR);
        bench.model.travel(FAR);
        assert!(bench.model.route().is_empty());
        // Only the last of the squares clicked during a question is asked about, after its answer.
        bench.model.travel(NEAR);
        bench.model.travel(FAR);
        bench.model.travel(NEAR);
        assert_eq!(bench.sent(), [question(FAR)]);
        bench.answer(straight(FAR));
        assert!(bench.model.route().is_empty());
        assert_eq!(bench.sent(), [question(NEAR)]);
        bench.answer(straight(NEAR));
        assert_eq!(bench.model.route(), [NEAR]);

        // A refusal of the replaced square is not news either.
        bench.model.travel(FAR);
        bench.model.travel(NEAR);
        bench.answer(Update::Route(Err("No way through.".into())));
        assert!(bench.model.messages().is_empty());
        assert_eq!(bench.sent(), [question(FAR), question(NEAR)]);
    }

    #[test]
    fn a_right_click_clears_a_shown_or_awaited_route() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let mut bench = Bench::new(true);
        let wakes = Arc::new(AtomicU32::new(0));
        let counter = wakes.clone();
        bench.model.set_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        bench.preview(NEAR);
        assert_eq!(bench.model.tile_actions(FAR), Some(vec![]));
        assert!(bench.model.route().is_empty());
        assert_eq!(bench.model.tile_actions(FAR), Some(vec![]));
        assert_eq!(wakes.load(Ordering::Relaxed), 1, "one more frame");
        assert!(!bench.model.busy() && bench.sent().is_empty());

        bench.model.travel(NEAR);
        assert_eq!(bench.sent(), [question(NEAR)], "not a confirmation");
        bench.model.tile_actions(NEAR);
        bench.answer(straight(NEAR));
        assert!(bench.model.route().is_empty());
        assert!(!bench.model.busy() && bench.sent().is_empty());
        bench.preview(NEAR);
    }

    #[test]
    fn a_command_outdates_the_preview_and_keys_still_queue() {
        let mut bench = Bench::new(true);
        bench.preview(NEAR);
        assert!(bench.model.press("l"));
        assert!(bench.model.route().is_empty());
        assert_eq!(bench.sent(), [step(1)]);
        bench.answer(Update::Rejected(String::new()));

        // The worker has not even taken the question when the first key is pressed.
        bench.model.travel(NEAR);
        assert!(bench.model.press("l") && bench.model.press("l"));
        assert!(bench.model.busy());
        bench.model.travel(FAR);
        assert_eq!(bench.sent(), [question(NEAR), step(1)]);
        bench.answer(straight(NEAR));
        assert!(bench.model.busy() && bench.model.route().is_empty());
        bench.answer(Update::Scene(Bench::view(2)));
        assert_eq!(bench.sent(), [step(2)], "the queued key");
        bench.answer(Update::Scene(Bench::view(3)));
        assert!(!bench.model.busy());

        // One wake may stand for both answers.
        bench.model.travel(NEAR);
        assert!(bench.model.press("l"));
        bench.reply(straight(NEAR));
        bench.answer(Update::Scene(Bench::view(4)));
        assert!(!bench.model.busy() && bench.model.route().is_empty());
        assert_eq!(bench.sent(), [question(NEAR), step(3)]);
        bench.preview(NEAR);
        bench.model.travel(NEAR);
        assert_eq!(bench.sent(), [walk(4, NEAR)]);
    }

    #[test]
    fn a_square_without_a_route_is_never_walked() {
        let mut bench = Bench::new(true);
        for (route, said) in [
            (Err("No way through.".to_owned()), vec!["No way through."]),
            (Ok(vec![]), vec![]),
        ] {
            bench.preview(FAR);
            bench.model.travel(NEAR);
            bench.answer(Update::Route(route));
            assert!(bench.model.route().is_empty());
            assert_eq!(bench.model.messages(), said);
            bench.model.travel(NEAR);
            assert_eq!(bench.sent(), [question(NEAR), question(NEAR)]);
            bench.answer(straight(NEAR));
            bench.model.log.clear();
        }

        bench.model.travel(FAR);
        assert_eq!(bench.sent(), [question(FAR)]);
        assert!(bench.replies.send(Err(io::Error::other("gone"))).is_ok());
        bench.model.poll();
        assert_eq!(bench.model.messages(), ["gone"]);
        bench.model.travel(FAR);
        assert!(!bench.model.busy() && bench.sent().is_empty());
    }

    #[test]
    fn a_route_marks_only_the_squares_of_the_view() {
        let mut bench = Bench::new(true);
        bench.model.travel(FAR);
        let steps = vec![
            [6, -3, -1],
            [6, -3, -2],
            [6, -4, -1],
            [8, -3, -1],
            [i32::MIN, i32::MAX, -1],
            [5, -3, -1],
        ];
        bench.answer(Update::Route(Ok(steps)));
        assert_eq!(bench.model.route(), [NEAR, FAR]);
        // Squares outside the view cannot be asked about.
        bench.model.travel(Pos { x: 3, y: 0 });
        assert_eq!(bench.sent(), [question(FAR)]);
        assert_eq!(bench.model.route(), [NEAR, FAR]);
    }

    fn set(mode: &str) -> Value {
        json!({"kind":"SetMovement","mode":mode})
    }

    fn cycle() -> Value {
        json!({"kind":"CycleMovement"})
    }

    #[test]
    fn a_movement_key_submits_the_action_of_its_entry() {
        let mut bench = Bench::with_menu();
        let keys = [
            ("r", set("Run")),
            ("w", set("Walk")),
            ("c", set("Crouch")),
            ("p", set("Prone")),
            ("\"", cycle()),
        ];
        for (revision, (key, action)) in (1..).zip(keys) {
            bench.open_menu();
            assert!(bench.model.press(key));
            assert!(bench.model.screens().is_empty() && bench.model.busy());
            assert_eq!(bench.sent(), [submitted(revision, action)], "{key}");
            bench.answer(Update::Scene(Bench::offering(revision + 1)));
        }
        // Outside the menu the key is the map's again.
        assert!(bench.model.press("c"));
        assert_eq!(bench.sent(), [submitted(6, json!({"kind":"Close"}))]);
    }

    #[test]
    fn an_open_movement_menu_keeps_the_map_still() {
        let mut bench = Bench::with_menu();
        bench.preview(NEAR);
        bench.open_menu();
        assert!(bench.model.press("l") && bench.model.press("RETURN"));
        assert!(!bench.model.invoke_action("RIGHT"));
        bench.model.travel(NEAR);
        bench.model.travel(FAR);
        bench.model.tile_actions(FAR);
        bench.model.pick_up("stone");
        bench.model.drop_item("stone");
        let unknown = bench
            .model
            .invoke_affordance("sprint", InvokeArgs::default());
        assert!(matches!(unknown, Err(InvokeError::Unknown(_))));
        assert_eq!(bench.model.screens().len(), 2);

        assert!(bench.model.press("ESC"));
        assert!(bench.model.screens().is_empty() && !bench.model.busy());
        assert!(bench.sent().is_empty());
        assert_eq!(bench.model.route(), [NEAR], "nothing happened to it");
        let late = bench.model.invoke_affordance("run", InvokeArgs::default());
        assert!(matches!(late, Err(InvokeError::NoScreen)));
        bench.model.travel(NEAR);
        assert_eq!(bench.sent(), [walk(1, NEAR)]);
    }

    #[test]
    fn movement_keys_wait_for_the_command_in_flight() {
        let mut bench = Bench::with_menu();
        // `r` is bound only in the menu that the key before it will open.
        assert!(bench.model.press("l") && !bench.model.press("r"));
        for key in ["\"", "ESC", "\"", "r", "c"] {
            assert!(bench.model.press(key), "{key}");
        }
        assert!(bench.model.screens().is_empty());
        assert!(!bench.model.invoke_action("open_movement"));
        assert_eq!(bench.sent(), [step(1)]);
        bench.answer(Update::Scene(Bench::offering(2)));
        assert_eq!(bench.sent(), [submitted(2, set("Run"))]);
        bench.answer(Update::Rejected("Too tired.".into()));
        assert_eq!(bench.model.messages(), ["Too tired."]);
        assert_eq!(bench.sent(), [submitted(2, json!({"kind":"Close"}))]);
    }

    #[test]
    fn a_lost_server_closes_the_movement_menu() {
        let mut bench = Bench::with_menu();
        bench.model.travel(NEAR);
        assert_eq!(bench.sent(), [question(NEAR)]);
        bench.open_menu();
        assert!(bench.replies.send(Err(io::Error::other("gone"))).is_ok());
        bench.model.poll();
        assert!(bench.model.screens().is_empty());
        assert!(!bench.model.press("\"") && bench.model.screens().is_empty());
    }

    #[test]
    fn a_frame_without_the_movement_menu_opens_none() {
        let mut bench = Bench::new(true);
        assert!(!bench.model.press("\"") && !bench.model.invoke_action("open_movement"));
        let mut extra = Bench::wire(1);
        extra["bindings"] = json!([{"id":"open_movement","name":"Movement Mode Menu",
            "keys":["\""],"action":null}]);
        bench.model.scene = Arc::new(scene(extra, None));
        assert!(!bench.model.press("\"") && bench.model.local_action("open_movement"));
        assert!(bench.model.screens().is_empty() && bench.sent().is_empty());
    }

    /// Two of the entries go by the same name, and the last one has no key.
    fn meals() -> Value {
        json!({"prompt":"Consume item","selected":"item:map-7","entries":[
            {"id":"item:map-7","keys":["a"],"name":"apple (95 kcal)","action":eat("map-7")},
            {"id":"item:map-8","keys":["b"],"name":"apple (95 kcal)","action":eat("map-8")},
            {"id":"ration","keys":["c"],"name":"Eat one serving","action":ration()},
            {"id":"item:map-9","keys":[],"name":"plum (30 kcal)","action":eat("map-9")}]})
    }

    fn eat(id: &str) -> Value {
        json!({"kind":"EatItem","id":id})
    }

    fn ration() -> Value {
        json!({"kind":"Eat","units":1})
    }

    /// What a click on the row `id` of a menu, or Return, asks for.
    fn choose(model: &mut ExpGameModel, id: &str) -> Result<(), InvokeError> {
        let Some(Component::List(list)) = &model.screens().last().unwrap().root else {
            panic!("no list");
        };
        let affordance = list.activate.clone().unwrap();
        let args = InvokeArgs {
            row: Some(id.to_owned()),
            ..InvokeArgs::default()
        };
        model.invoke_affordance(&affordance, args)
    }

    #[test]
    fn an_engine_dialog_sends_the_selected_action_and_can_be_cancelled() {
        let mut bench = Bench::with_menu();
        let action = json!({"kind":"CraftItem","recipe":"test","component":"material"});
        let frame = &mut Arc::get_mut(&mut bench.model.scene).unwrap().frame;
        frame.menus.insert(
            "recipes".into(),
            serde_json::from_value(json!({
                "prompt":"Choose","selected":"test","entries":[
                    {"id":"test","name":"Test","keys":["a"],"action":action}]
            }))
            .unwrap(),
        );
        frame.bindings.push(Binding {
            id: "recipes".into(),
            name: "Choose".into(),
            keys: vec!["v".into()],
            action: None,
        });
        assert!(bench.model.press("v") && bench.model.press("ESC"));
        assert!(bench.sent().is_empty());
        assert!(bench.model.press("v") && bench.model.press("a"));
        assert_eq!(bench.sent(), [submitted(1, action)]);
    }

    #[test]
    fn each_menu_takes_only_its_own_entries() {
        let mut bench = Bench::with_menu();
        // Each menu with a key and an entry of the other one.
        for (opener, selected, key, entry) in [
            ("E", "item:map-7", "w", "walk"),
            ("\"", "walk", "a", "item:map-7"),
            ("E", "item:map-7", "\"", "cycle_move"),
            ("\"", "walk", "E", "ration"),
        ] {
            assert!(bench.model.press(opener));
            let focus = bench.model.screens()[1].focus.clone().unwrap();
            assert_eq!(focus.row_id.as_deref(), Some(selected));
            assert!(bench.model.press(key), "{key}");
            let other = choose(&mut bench.model, entry);
            assert!(matches!(other, Err(InvokeError::Unknown(_))), "{entry}");
            let other = bench.model.invoke_affordance(entry, InvokeArgs::default());
            assert!(matches!(other, Err(InvokeError::Unknown(_))), "{entry}");
            let focus = bench.model.screens()[1].focus.clone().unwrap();
            assert_eq!(focus.row_id.as_deref(), Some(selected));
            assert!(bench.model.press("ESC") && bench.model.screens().is_empty());
            assert!(!bench.model.busy() && bench.sent().is_empty());
        }
    }

    #[test]
    fn food_is_eaten_by_the_id_of_its_entry() {
        let mut bench = Bench::with_menu();
        let keys = [("a", eat("map-7")), ("b", eat("map-8")), ("c", ration())];
        for (revision, (key, action)) in (1..).zip(keys) {
            assert!(bench.model.press("E") && bench.model.press(key));
            assert!(bench.model.screens().is_empty() && bench.model.busy());
            assert_eq!(bench.sent(), [submitted(revision, action)], "{key}");
            bench.answer(Update::Scene(Bench::offering(revision + 1)));
        }
        let rows = [("item:map-8", eat("map-8")), ("item:map-9", eat("map-9"))];
        for (revision, (id, action)) in (4..).zip(rows) {
            assert!(bench.model.invoke_action("eat"));
            assert!(choose(&mut bench.model, id).is_ok());
            assert_eq!(bench.sent(), [submitted(revision, action)], "{id}");
            bench.answer(Update::Scene(Bench::offering(revision + 1)));
        }
    }

    #[test]
    fn queued_keys_reach_the_menu_opened_before_them() {
        let mut bench = Bench::with_menu();
        assert!(bench.model.press("l") && !bench.model.press("b"));
        for key in ["E", "ESC", "\"", "r", "E", "b"] {
            assert!(bench.model.press(key), "{key}");
        }
        assert!(!bench.model.invoke_action("eat") && bench.model.screens().is_empty());
        assert_eq!(bench.sent(), [step(1)]);
        bench.answer(Update::Scene(Bench::offering(2)));
        assert_eq!(bench.sent(), [submitted(2, set("Run"))]);
        bench.answer(Update::Scene(Bench::offering(3)));
        assert_eq!(bench.sent(), [submitted(3, eat("map-8"))]);
        bench.answer(Update::Rejected("Too full.".into()));
        assert_eq!(bench.model.messages(), ["Too full."]);
        assert!(!bench.model.busy() && bench.model.screens().is_empty());
    }

    #[test]
    fn an_eat_binding_with_an_action_opens_no_menu() {
        for consume in [Value::Null, meals()] {
            let mut bench = Bench::new(true);
            let direct = |revision: u64| {
                let mut extra = Bench::wire(revision);
                extra["bindings"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"id":"eat","name":"Consume item","keys":["E"],"action":ration()}));
                extra["consume"] = consume.clone();
                Arc::new(scene(extra, None))
            };
            bench.model.scene = direct(1);
            assert!(!bench.model.local_action("eat"));
            assert!(bench.model.press("E") && bench.model.screens().is_empty());
            assert_eq!(bench.sent(), [submitted(1, ration())]);
            // No menu will open, so the key after it is not kept for one.
            assert!(bench.model.press("E") && !bench.model.press("a"));
            bench.answer(Update::Scene(direct(2)));
            assert_eq!(bench.sent(), [submitted(2, ration())]);
            bench.answer(Update::Scene(direct(3)));
            assert!(bench.model.invoke_action("eat") && bench.model.screens().is_empty());
            assert_eq!(bench.sent(), [submitted(3, ration())]);
        }
    }

    fn restart() -> Value {
        json!({"kind":"Restart"})
    }

    impl ExpGameModel {
        /// Whether the dialog of a finished game is open.
        fn ending(&self) -> bool {
            let top = self.screens().last();
            top.is_some_and(|s| s.screen_id == choices::GAME_OVER)
        }
    }

    #[test]
    fn the_end_of_a_game_drops_what_was_queued_for_it() {
        let mut bench = Bench::new(true);
        bench.model.travel(NEAR);
        for _ in 0..3 {
            assert!(bench.model.press("l"));
        }
        assert_eq!(bench.sent(), [question(NEAR), step(1)]);
        bench.reply(straight(NEAR));
        bench.answer(Update::Scene(Bench::ended(2)));
        assert!(bench.model.ending() && !bench.model.busy());
        assert!(bench.model.pending.is_empty() && bench.model.route().is_empty());

        // The dialog leaves nothing to the map below it.
        assert!(bench.model.press("l"));
        bench.model.travel(NEAR);
        assert!(bench.model.ending() && bench.sent().is_empty());
    }

    #[test]
    fn a_choice_restarts_the_game_once() {
        type Choose = fn(&mut ExpGameModel);
        let choices: [Choose; 3] = [
            |model| assert!(model.press("r")),
            |model| assert!(model.press("R")),
            |model| assert!(choose(model, "restart").is_ok()),
        ];
        for restart_by in choices {
            let mut bench = Bench::dying();
            restart_by(&mut bench.model);
            assert!(bench.model.busy() && bench.model.screens().is_empty());
            // The key is bound on the map too, but the restart is already on its way.
            assert!(bench.model.press("r") && bench.model.pending.is_empty());
            let late = bench
                .model
                .invoke_affordance("restart", InvokeArgs::default());
            assert!(matches!(late, Err(InvokeError::NoScreen)));
            assert_eq!(bench.sent(), [submitted(2, restart())]);

            bench.answer(Update::Scene(Bench::view(3)));
            assert!(!bench.model.busy() && bench.model.screens().is_empty());
            assert!(bench.sent().is_empty());
            assert!(bench.model.press("l"));
            assert_eq!(bench.sent(), [step(3)]);
            // The next game ends with a dialog of its own.
            bench.answer(Update::Scene(Bench::ended(4)));
            assert!(bench.model.ending());
        }
    }

    #[test]
    fn a_dismissed_end_leaves_the_map_and_the_restart_key() {
        let mut bench = Bench::dying();
        assert!(bench.model.press("ESC"));
        assert!(bench.model.screens().is_empty() && bench.sent().is_empty());
        assert_eq!(bench.model.scene.frame.revision, 2);
        bench.model.poll();
        assert!(bench.model.screens().is_empty(), "it stays closed");
        assert!(!bench.model.press("l"));
        assert!(bench.model.press("r") && bench.model.press("r"));
        assert_eq!(bench.sent(), [submitted(2, restart())]);
        bench.answer(Update::Rejected("Not yet.".into()));
        assert_eq!(bench.model.messages(), ["Not yet."]);
        assert!(!bench.model.busy() && bench.sent().is_empty());
        assert!(bench.model.invoke_action("restart"));
        assert_eq!(bench.sent(), [submitted(2, restart())]);
    }

    #[test]
    fn a_server_lost_at_the_restart_leaves_no_dialog() {
        let mut bench = Bench::dying();
        assert!(bench.model.press("r"));
        assert_eq!(bench.sent(), [submitted(2, restart())]);
        assert!(bench.replies.send(Err(io::Error::other("gone"))).is_ok());
        bench.model.poll();
        assert_eq!(bench.model.messages(), ["gone"]);
        assert!(bench.model.screens().is_empty() && !bench.model.busy());
        assert!(!bench.model.press("r") && !bench.model.invoke_action("restart"));
        assert!(bench.model.screens().is_empty() && bench.sent().is_empty());
    }

    /// Shows `view` until a command, then `next`.
    #[cfg(unix)]
    const SERVER: &str = r#"#!/bin/sh
dir=${0%/*}
while IFS= read -r line; do
    printf '%s\n' "$line" >> "$dir/requests"
    case $line in
        *'"op":"Hello"'*) echo '{"version":1}' ;;
        *'"op":"Query"'*) echo '{"state":{}}' ;;
        *'"op":"Desktop"'*) cat "$dir/view" ;;
        *) mv "$dir/next" "$dir/view"; echo '{"status":"Completed"}' ;;
    esac
done
"#;

    #[cfg(unix)]
    #[test]
    fn a_save_of_a_lost_game_opens_with_its_end() {
        use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let name = format!("exp-game-over-{}", std::process::id());
        let dir = Scratch(std::env::temp_dir().join(name));
        fs::create_dir(&dir.0).unwrap();
        let path = |name: &str| dir.0.join(name);
        for (name, extra) in [("view", Bench::over(1)), ("next", Bench::wire(2))] {
            let reply = json!({"frame":desktop(extra)});
            fs::write(path(name), format!("{reply}\n")).unwrap();
        }
        fs::write(path("server"), SERVER).unwrap();
        fs::set_permissions(path("server"), fs::Permissions::from_mode(0o755)).unwrap();

        let mut model = ExpGameModel::connect(&path("server"), &path("unused"), None).unwrap();
        let (tx, woken) = mpsc::channel();
        model.set_waker(Arc::new(move || {
            let _ = tx.send(());
        }));
        assert!(model.ending() && !model.busy());
        assert!(model.press("r") && model.screens().is_empty());
        while model.busy() {
            woken.recv_timeout(Duration::from_secs(60)).unwrap();
            model.poll();
        }
        assert!(model.messages().is_empty(), "{:?}", model.messages());
        assert_eq!(model.scene.frame.revision, 2);
        assert!(model.screens().is_empty());
        let requests = fs::read_to_string(path("requests")).unwrap();
        let sent = requests.lines().filter(|l| l.contains("\"Submit\""));
        let actions: Vec<_> = sent
            .map(|l| serde_json::from_str::<Value>(l).unwrap()["action"].clone())
            .collect();
        assert_eq!(actions, [restart()]);
    }

    #[test]
    fn the_end_dialog_opens_over_the_map_and_takes_return_and_its_key() {
        use egui::{Event, Key};
        use egui_kittest::{Harness, kittest::Queryable};
        let Bench {
            model,
            requests,
            replies,
        } = Bench::dying();
        let mut configured = false;
        let mut h = Harness::builder().with_size([1280., 880.]).build_ui_state(
            move |ui, app: &mut bn_client_egui::App<ExpGameModel>| {
                if !std::mem::replace(&mut configured, true) {
                    configure(ui.ctx(), None);
                }
                app.show(ui);
            },
            app(model),
        );
        let sent = || -> Vec<Value> { requests.try_iter().map(|(request, _)| request).collect() };
        let prompt = "You died.  2 kills";
        h.run_steps(3);
        assert!(h.query_all_by_label(prompt).next().is_some());
        assert!(sent().is_empty());
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(sent(), [submitted(2, restart())]);
        assert!(replies.send(Ok(Update::Scene(Bench::view(3)))).is_ok());
        h.run_steps(3);
        assert!(h.query_all_by_label(prompt).next().is_none());

        // The next game is lost by a step. Its dialog is closed first and the map takes the key.
        h.event(Event::Text("l".into()));
        h.run_steps(3);
        assert_eq!(sent(), [step(3)]);
        assert!(replies.send(Ok(Update::Scene(Bench::ended(4)))).is_ok());
        h.run_steps(3);
        assert!(h.query_all_by_label(prompt).next().is_some());
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.query_all_by_label(prompt).next().is_none());
        assert!(sent().is_empty());
        h.event(Event::Text("R".into()));
        h.run_steps(3);
        assert_eq!(sent(), [submitted(4, restart())]);
    }

    #[test]
    fn the_menu_dialogs_take_keys_clicks_and_the_palette() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::{
            Harness,
            kittest::{NodeT, Queryable},
        };
        /// A new dialog is laid out unseen and disabled, then takes the height of its rows, which moves them.
        /// This waits until its first row called `label` can take a click and stays where it is.
        fn settle(h: &mut Harness<'_, bn_client_egui::App<ExpGameModel>>, label: &str) {
            let mut last = None;
            let settled = (0..20).any(|_| {
                let row = h.get_all_by_label(label).next().unwrap();
                let at = (!row.accesskit_node().is_disabled()).then(|| row.rect());
                let still = at.is_some() && at == last;
                last = at;
                if !still {
                    h.run_steps(1);
                }
                still
            });
            assert!(settled, "the dialog never came to rest");
        }
        let Bench {
            model,
            requests,
            replies,
        } = Bench::with_menu();
        let mut configured = false;
        let mut h = Harness::builder().with_size([1280., 880.]).build_ui_state(
            move |ui, app: &mut bn_client_egui::App<ExpGameModel>| {
                if !std::mem::replace(&mut configured, true) {
                    configure(ui.ctx(), None);
                }
                app.show(ui);
            },
            app(model),
        );
        h.run_steps(3);
        let sent = || -> Vec<Value> { requests.try_iter().map(|(request, _)| request).collect() };

        h.event(Event::Text("\"".into()));
        h.run_steps(3);
        let prompt = "Change to which movement mode?";
        assert!(h.query_all_by_label(prompt).next().is_some());
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.query_all_by_label(prompt).next().is_none());
        assert!(sent().is_empty());

        // Walk has the focus first. Crouch is below it.
        h.event(Event::Text("\"".into()));
        h.run_steps(3);
        h.key_press(Key::ArrowDown);
        h.run_steps(3);
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(sent(), [submitted(1, set("Crouch"))]);
        assert!(replies.send(Ok(Update::Scene(Bench::offering(2)))).is_ok());
        h.run_steps(3);

        h.key_press_modifiers(Modifiers::COMMAND, Key::P);
        h.run_steps(3);
        h.get_by_label("Movement Mode Menu (\")").click();
        h.run_steps(3);
        assert_eq!(h.state().model.screens().len(), 2);
        assert!(sent().is_empty());
        settle(&mut h, "Prone");
        assert!(sent().is_empty());
        // One press and release.
        h.get_by_label("Prone").click();
        h.run_steps(3);
        assert_eq!(sent(), [submitted(2, set("Prone"))]);
        assert!(h.state().model.screens().is_empty());
        assert!(replies.send(Ok(Update::Scene(Bench::offering(3)))).is_ok());
        h.run_steps(3);

        // The map's own `c` stays out of the dialog.
        h.event(Event::Text("\"".into()));
        h.run_steps(3);
        h.event(Event::Text("c".into()));
        h.run_steps(3);
        assert_eq!(sent(), [submitted(3, set("Crouch"))]);
        assert!(replies.send(Ok(Update::Scene(Bench::offering(4)))).is_ok());
        h.run_steps(3);

        // The food menu starts on its own first entry, wherever the focus of the other one was.
        let prompt = "Consume item";
        let apple = "apple (95 kcal)";
        h.event(Event::Text("E".into()));
        h.run_steps(3);
        assert!(h.query_all_by_label(prompt).next().is_some());
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.query_all_by_label(prompt).next().is_none());
        assert!(sent().is_empty());
        h.event(Event::Text("E".into()));
        h.run_steps(3);
        h.key_press(Key::ArrowDown);
        h.run_steps(3);
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(sent(), [submitted(4, eat("map-8"))]);
        assert!(replies.send(Ok(Update::Scene(Bench::offering(5)))).is_ok());
        h.run_steps(3);

        h.key_press_modifiers(Modifiers::COMMAND, Key::P);
        h.run_steps(3);
        h.get_by_label("Consume item (E)").click();
        h.run_steps(3);
        settle(&mut h, apple);
        assert_eq!(h.get_all_by_label(apple).count(), 2);
        h.get_all_by_label(apple).nth(1).unwrap().click();
        h.run_steps(3);
        assert_eq!(sent(), [submitted(5, eat("map-8"))]);
        assert!(replies.send(Ok(Update::Scene(Bench::offering(6)))).is_ok());
        h.run_steps(3);

        h.event(Event::Text("E".into()));
        h.run_steps(3);
        settle(&mut h, "plum (30 kcal)");
        h.get_by_label("plum (30 kcal)").click();
        h.run_steps(3);
        assert_eq!(sent(), [submitted(6, eat("map-9"))]);
    }

    #[test]
    fn a_dialog_hides_the_tooltip_of_a_square_beside_it() {
        use egui::{Event, Key, Order, pos2};
        use egui_kittest::{Harness, kittest::Queryable};
        type H<'a> = Harness<'a, bn_client_egui::App<ExpGameModel>>;
        /// Whether a layer of this order is drawn. A tooltip without text has one too.
        fn draws(h: &H, order: Order) -> bool {
            let shown = h.ctx.memory(|m| m.areas().visible_layer_ids());
            shown.iter().any(|layer| layer.order == order)
        }
        // Soil all over a small window, with the player in the middle.
        let mut wire = Bench::wire(1);
        wire["viewport"]["rows"] = json!(vec!["B".repeat(41); 41]);
        wire["position"] = json!([25, 17, -1]);
        wire["bindings"] = json!([{"id":"eat","name":"Consume item","keys":["E"],"action":null}]);
        wire["consume"] = meals();
        let mut bench = Bench::new(false);
        bench.model.scene = Arc::new(scene(wire, None));
        let mut configured = false;
        let mut h: H = Harness::builder().with_size([480., 320.]).build_ui_state(
            move |ui, app: &mut bn_client_egui::App<ExpGameModel>| {
                if !std::mem::replace(&mut configured, true) {
                    configure(ui.ctx(), None);
                }
                app.show(ui);
            },
            app(bench.model),
        );
        h.run_steps(3);
        h.hover_at(pos2(12., 12.));
        h.run_steps(4);
        assert!(draws(&h, Order::Tooltip) && h.query_by_label("t_soil").is_some());

        h.event(Event::Text("E".into()));
        h.run_steps(2);
        // The pointer rests, then moves to another point of the map that the dialog leaves free.
        for at in [pos2(12., 12.), pos2(40., 14.)] {
            h.hover_at(at);
            for _ in 0..6 {
                h.run_steps(1);
                let under = h.ctx.layer_id_at(at).unwrap();
                assert!(draws(&h, Order::Middle) && under.order == Order::Background);
                assert!(!draws(&h, Order::Tooltip), "a tooltip at {at:?}");
            }
        }

        h.key_press(Key::Escape);
        h.run_steps(4);
        assert!(h.state().model.screens().is_empty());
        assert!(draws(&h, Order::Tooltip) && h.query_by_label("t_soil").is_some());
    }

    #[test]
    fn only_a_whole_route_to_the_target_is_read() {
        let read = |reply: Value| read_route(reply.to_string().as_bytes(), &json!([2, -1, 0]));
        let steps = vec![[1, 0, 0], [2, -1, 0]];
        assert_eq!(read(json!({"status":"Route","steps":steps})), Ok(steps));
        assert_eq!(read(json!({"status":"Route","steps":[]})), Ok(vec![]));
        let refused = json!({"status":"Rejected","detail":"No way through.","code":"no_route"});
        assert_eq!(read(refused), Err("No way through.".to_owned()));
        for bad in [
            json!({"status":"Route"}),
            json!({"status":"Route","steps":[[1, 0, 0]]}),
            json!({"status":"Route","steps":[[1, 0], [2, -1, 0]]}),
            json!({"status":"Route","steps":[[1, 0, 0, 0], [2, -1, 0]]}),
            json!({"status":"Route","steps":[[1.5, 0, 0], [2, -1, 0]]}),
            json!({"status":"Completed"}),
            json!({"steps":[[2, -1, 0]]}),
            Value::Null,
        ] {
            assert!(read(bad.clone()).is_err(), "{bad}");
        }
        assert!(read_route(b"not json\n", &Value::Null).is_err());
    }
}
