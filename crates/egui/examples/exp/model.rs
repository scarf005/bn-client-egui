//! The only place the example knows the server's wire format.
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
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Arc, mpsc},
};

pub fn configure(ctx: &egui::Context, root: Option<&Path>, dark: bool) {
    tokens::apply(ctx);
    if !dark {
        ctx.set_theme(egui::Theme::Light);
        ctx.all_styles_mut(|s| {
            let mut v = egui::Visuals::light();
            v.disabled_alpha = 0.87;
            v.weak_text_color = Some(egui::Color32::from_rgb(83, 100, 103));
            v.window_shadow = egui::Shadow::NONE;
            v.window_corner_radius = egui::CornerRadius::same(3);
            v.window_fill = egui::Color32::from_rgb(252, 252, 250);
            v.panel_fill = egui::Color32::from_rgb(244, 245, 242);
            v.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(225, 231, 229);
            v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(200, 222, 219);
            s.visuals = v;
        });
    }
    fonts::install_bundled(ctx);
    if let Some(root) = root {
        fonts::install(ctx, root);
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
struct Frame {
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
    labels: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct View {
    origin: [i32; 3],
    rows: Vec<String>,
    palette: BTreeMap<char, String>,
    actors: Vec<Actor>,
    inventory: Option<Inventory>,
}

#[derive(Deserialize)]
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
}

struct Server {
    child: Child,
    reader: BufReader<ChildStdout>,
    counter: u64,
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

impl Server {
    fn ask(&mut self, req: Value) -> io::Result<Value> {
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
        Ok(serde_json::from_slice(&line)?)
    }

    fn view(&mut self) -> io::Result<Scene> {
        let mut reply = self.ask(json!({"op":"Desktop","radius":31}))?;
        if reply["status"] != "Desktop" {
            return Err(io::Error::other(reply.to_string()));
        }
        Scene::from_frame(serde_json::from_value(reply["frame"].take())?)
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
        let messages = reply["events"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .rev()
            .take(24)
            .rev()
            .map(|e| {
                format!(
                    "{} s   {}   {}",
                    e["at_s"],
                    e["kind"].as_str().unwrap_or_default(),
                    e["subject"].as_str().unwrap_or_default()
                )
            })
            .collect();
        Ok(Update::Scene(Box::new(self.view()?), messages))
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
    cells: Vec<Cell>,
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
    fn from_frame(frame: Frame) -> io::Result<Self> {
        let v = &frame.viewport;
        let labels = &frame.labels;
        for key in [
            "inventory",
            "character",
            "take",
            "drop",
            "ground",
            "controls",
            "log",
            "player",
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
        let index = |at| {
            let p = xy(at) - xy(v.origin);
            if !(0..size.x).contains(&p.x) || !(0..size.y).contains(&p.y) || at[2] != v.origin[2] {
                return Err(io::Error::other("invalid viewport position"));
            }
            Ok((p.y * size.x + p.x) as usize)
        };
        let mut cells = Vec::with_capacity((size.x * size.y) as usize);
        for (y, row) in v.rows.iter().enumerate() {
            if row.chars().count() != size.x as usize {
                return Err(io::Error::other("ragged viewport"));
            }
            for (x, ch) in row.chars().enumerate() {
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
                let mut cell = Cell::default();
                let mut terrain = layer(id, ch, color);
                if let Some(base) = frame.terrain_below.get(&ch).and_then(|g| v.palette.get(g)) {
                    let mut ground = layer(base, '\0', color);
                    ground.terrain = true;
                    cell.layers.push(ground);
                } else {
                    terrain.terrain = true;
                }
                terrain.seed =
                    (v.origin[0] as u32 + x as u32) ^ ((v.origin[1] as u32 + y as u32) << 16);
                push(&mut cell, terrain, id);
                cells.push(cell);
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
                push(&mut cells[index(at)?], sprite.clone(), &item.name);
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
        for actor in &v.actors {
            let (id, glyph, color) = match actor.role.as_str() {
                "Npc" => ("npc_male", '@', Rgb(98, 190, 240)),
                _ => ("mon_dog", 'd', Rgb(205, 125, 88)),
            };
            let mut sprite = layer(id, glyph, color);
            sprite.creature = true;
            push(
                &mut cells[index(actor.position)?],
                sprite,
                labels.get(&actor.role).unwrap_or(&actor.role),
            );
            if actor.role == "Npc" {
                // Cosmetic clothing variants only. They never enter the inventory.
                let coat = ["hoodie", "jacket_light", "jacket_leather"][actor.id as usize % 3];
                cells[index(actor.position)?]
                    .layers
                    .extend(["jeans", "boots", "tshirt", coat, "hat_ball"].map(worn));
            }
        }
        let player = &mut cells[index(frame.position)?];
        let mut sprite = layer("player_male", '@', Rgb(248, 210, 75));
        sprite.creature = true;
        push(player, sprite, &labels["player"]);
        player.layers.extend(outfit);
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
        Ok(Self {
            frame,
            size,
            cells,
            inventory,
            ground,
            sheet,
            pack,
        })
    }
}

enum Update {
    Scene(Box<Scene>, Vec<String>),
    Rejected(String),
}

pub struct ExpGameModel {
    scene: Scene,
    tx: mpsc::SyncSender<(Value, Waker)>,
    rx: mpsc::Receiver<io::Result<Update>>,
    wake: Waker,
    busy: bool,
    stopped: bool,
    log: Vec<String>,
    pending: std::collections::VecDeque<String>,
}

impl ExpGameModel {
    pub fn connect(server: &Path, scenario: &Path, state: Option<&Path>) -> io::Result<Self> {
        let mut cmd = Command::new(server);
        if let Some(path) = state {
            cmd.arg("--state").arg(path);
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let reader = BufReader::new(child.stdout.take().unwrap());
        let mut server = Server {
            child,
            reader,
            counter: 0,
        };
        let hello = server.ask(json!({"op":"Hello"}))?;
        if hello["version"] != 1 {
            return Err(io::Error::other(hello.to_string()));
        }
        let mut result = server.ask(json!({"op":"Query"}))?;
        if result["code"] == "no_session" {
            let setup: Value = serde_json::from_slice(&std::fs::read(scenario)?)?;
            result = server.ask(json!({"op":"Open","version":1,"setup":setup}))?;
        }
        if !result["state"].is_object() {
            return Err(io::Error::other(result.to_string()));
        }
        let scene = server.view()?;
        let log = vec![scene.frame.labels["controls"].clone()];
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
            Ok(Update::Scene(scene, messages)) => {
                self.scene = *scene;
                for message in messages {
                    self.say(message);
                }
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
        if !(0..self.size().x).contains(&at.x) || !(0..self.size().y).contains(&at.y) {
            return Cell::default();
        }
        self.scene.cells[(at.y * self.size().x + at.x) as usize].clone()
    }
    fn sidebar(&self) -> Vec<Line> {
        self.scene
            .frame
            .status
            .iter()
            .map(|text| {
                vec![Span {
                    text: text.clone(),
                    color: Rgb(42, 95, 105),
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
