//! The keyboard of a frame: the keys the client keeps for its own view and focus, the keys that go to the engine,
//! and the held walk.

use super::App;
use super::component::{PANELS, WorldMap};
use crate::{a11y, iso};
use bn_client_core::protocol::PanelKind;
use bn_client_core::{GameModel, OVERMAP_LEVELS, Pos, interaction, keys};
use eframe::egui;

/// A key pressed this frame, named like the engine's keys (`SPACE`, `ESC`, `RETURN`, `CTRL+S`); a typed
/// character is its text.
pub(super) struct FrameKey {
    pub token: String,
    /// The key pressed and its modifiers; none for typed text.
    pub key: Option<(egui::Key, egui::Modifiers)>,
}

/// The key an input event is, when it is one.
pub(super) fn frame_key(e: &egui::Event) -> Option<FrameKey> {
    match e {
        egui::Event::Text(t) => Some(FrameKey {
            token: if t == " " { "SPACE".into() } else { t.clone() },
            key: None,
        }),
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => key_name(*key, *modifiers).map(|token| FrameKey {
            token,
            key: Some((*key, *modifiers)),
        }),
        // The platform hands the clipboard's chords over as its commands, not as their keys.
        egui::Event::Cut => clipboard_chord(egui::Key::X),
        egui::Event::Copy => clipboard_chord(egui::Key::C),
        egui::Event::Paste(_) => clipboard_chord(egui::Key::V),
        _ => None,
    }
}

/// Ctrl and `key`, the chord the platform turned into a clipboard command.
fn clipboard_chord(key: egui::Key) -> Option<FrameKey> {
    let mods = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
    key_name(key, mods).map(|token| FrameKey {
        token,
        key: Some((key, mods)),
    })
}

/// The keys pressed this frame, in the order they came; text an input method commits at once is a key per character.
pub(super) fn frame_keys(ctx: &egui::Context) -> Vec<FrameKey> {
    let typed = |e: &egui::Event| match e {
        egui::Event::Text(t) => t.chars().map(|c| egui::Event::Text(c.into())).collect(),
        e => vec![e.clone()],
    };
    ctx.input(|i| {
        i.events
            .iter()
            .flat_map(typed)
            .filter_map(|e| frame_key(&e))
            .collect()
    })
}

/// The keys that move among rows, tabs and squares: a window with the keyboard keeps them whether or not it can
/// move any further.
const NAVIGATION: [&str; 8] = [
    "UP", "DOWN", "LEFT", "RIGHT", "PPAGE", "NPAGE", "HOME", "END",
];

/// The client's own windows that can have the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyWindow {
    Panel(PanelKind),
    WorldMap,
    Settings,
}

impl KeyWindow {
    /// The kind the window is shown and kept as.
    pub(super) fn kind(self) -> String {
        match self {
            Self::Panel(panel) => {
                let action = PANELS.iter().find(|(p, _)| *p == panel).map(|(_, id)| id);
                format!("panel:{}", action.unwrap_or(&""))
            }
            Self::WorldMap => "world-map".into(),
            Self::Settings => "client-settings".into(),
        }
    }
}

impl<M: GameModel> App<M> {
    /// Hands the frame's keys to whoever has the keyboard.
    pub(super) fn keys(&mut self, ctx: &egui::Context) {
        // Esc interrupts a running activity, and then does nothing else; with none running it goes on like any key
        // (leaves look mode, acknowledges a popup, closes a screen, else opens the main menu).
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && self.model.interrupt() {
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(
                        e,
                        egui::Event::Key {
                            key: egui::Key::Escape,
                            ..
                        }
                    )
                })
            });
        }
        self.palette_keys(ctx);
        // The palette and an open menu of the client (the map's right-click menu) have the keyboard; Escape closes
        // them.
        let client = self.palette.is_some() || egui::Popup::is_any_open(ctx);
        let screen = interaction::holding(self.model.screens()).is_some();
        if !client {
            self.window_keys(ctx, screen);
            match screen {
                true => self.component_keys(ctx),
                false => self.game_keys(ctx),
            }
        }
        // Whichever screen took the keys, the walk ends with its key.
        self.release_hold_when_up(ctx);
        // Arrow keys belong to the game, whichever widget was clicked last; Tab still moves focus.
        if let Some(id) = ctx.memory(|m| m.focused()) {
            ctx.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
        }
    }

    /// Whether the client's own window `window` is open.
    fn is_open(&self, window: KeyWindow) -> bool {
        match window {
            KeyWindow::Panel(panel) => self.panels.contains_key(&panel),
            KeyWindow::WorldMap => self.world_map.is_some(),
            KeyWindow::Settings => self.client_settings,
        }
    }

    /// The window that just opened has the keyboard, and so has the one the pointer pressed on; a press on
    /// anything else (the map, the sidebar, an engine screen) gives it back to the game, and so does an engine
    /// screen that opens.
    fn follow_key_window(&mut self, ctx: &egui::Context, screen: bool) {
        let open = PANELS
            .map(|(panel, _)| KeyWindow::Panel(panel))
            .into_iter()
            .chain([KeyWindow::WorldMap, KeyWindow::Settings])
            .filter(|w| self.is_open(*w))
            .collect::<Vec<_>>();
        if let Some(at) = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos())) {
            let layer = at.and_then(|at| ctx.layer_id_at(at));
            self.key_window = open
                .iter()
                .copied()
                .find(|w| layer.is_some_and(|l| l.id == a11y::dialog_id(&w.kind())));
        }
        let opened = open
            .iter()
            .rfind(|w| !self.known_windows.contains(w))
            .copied();
        let screen_opened = screen && !self.screen_shown;
        self.screen_shown = screen;
        self.key_window = opened
            .or(self.key_window.filter(|_| !screen_opened))
            .filter(|w| open.contains(w));
        self.known_windows = open;
    }

    /// The keys the window with the keyboard uses are its own and never reach the game. A text box has the
    /// typing, and look and aim keep the keys for the cursor they move, unless the player clicked a window over an
    /// engine `screen`.
    fn window_keys(&mut self, ctx: &egui::Context, screen: bool) {
        self.follow_key_window(ctx, screen);
        let Some(window) = self.key_window else {
            return;
        };
        if ctx.text_edit_focused() || (self.model.focus().is_some() && !screen) {
            return;
        }
        ctx.input_mut(|i| {
            i.events
                .retain(|e| !frame_key(e).is_some_and(|k| self.window_takes(window, &k)))
        });
    }

    /// Whether `key` is one `window` uses, which it then has run. Escape closes the window; the rest is the
    /// window's own: a panel's list cursor and tabs, the map's panning and levels.
    fn window_takes(&mut self, window: KeyWindow, key: &FrameKey) -> bool {
        if key.key.is_some_and(|(_, mods)| mods.alt || mods.ctrl) {
            return false;
        }
        let token = key.token.as_str();
        if token == "ESC" {
            match window {
                KeyWindow::Panel(panel) => self.panels.remove(&panel).is_some(),
                KeyWindow::WorldMap => self.world_map.take().is_some(),
                KeyWindow::Settings => std::mem::take(&mut self.client_settings),
            };
            return true;
        }
        match window {
            KeyWindow::Panel(panel) => {
                // Read-only panels have no list cursor or tabs. Keep navigation on the map.
                if PANELS
                    .iter()
                    .any(|(kind, id)| *kind == panel && self.model.local_action(id))
                {
                    return false;
                }
                let (Some(focus), Some(screen)) =
                    (self.panels.get_mut(&panel), self.model.watched_panel(panel))
                else {
                    return false;
                };
                let pages = self.screens.list_pages.borrow();
                let page = |id: &str| {
                    let at = (screen.screen_id.clone(), id.to_string());
                    pages.get(&at).copied().unwrap_or(1)
                };
                let model = &self.model;
                let moved = focus.press_focus(screen, token, &page, &|list| model.rows(list));
                moved.consumed || NAVIGATION.contains(&token)
            }
            KeyWindow::WorldMap => {
                let actions = self.model.actions();
                let bound = |id: &str| {
                    actions
                        .iter()
                        .any(|a| a.id == id && a.keys.iter().any(|k| k == token))
                };
                let Some(map) = self.world_map.as_mut() else {
                    return false;
                };
                match token {
                    "UP" => map.pan.y -= 1,
                    "DOWN" => map.pan.y += 1,
                    "LEFT" => map.pan.x -= 1,
                    "RIGHT" => map.pan.x += 1,
                    _ if NAVIGATION.contains(&token) => {}
                    _ if bound("LEVEL_UP") => map.level = (map.level + 1).min(OVERMAP_LEVELS),
                    _ if bound("LEVEL_DOWN") => map.level = (map.level - 1).max(-OVERMAP_LEVELS),
                    _ => return false,
                }
                true
            }
            // Its widgets read the keys themselves; the game does not get the ones they move with.
            KeyWindow::Settings => false,
        }
    }

    /// Whether `key` moves among the widgets of the client settings, or presses one, while that window has the
    /// keyboard: it is the window's, and neither the game nor an engine screen gets it.
    pub(super) fn settings_key(&self, key: &FrameKey) -> bool {
        let plain = key.key.is_none_or(|(_, mods)| !mods.alt && !mods.ctrl);
        let moves = key.key.is_some()
            && (NAVIGATION.contains(&key.token.as_str())
                || matches!(key.token.as_str(), "TAB" | "BACKTAB" | "RETURN"));
        self.key_window == Some(KeyWindow::Settings) && plain && (moves || key.token == "SPACE")
    }

    /// Typed characters and special keys are game keys, after the client took its own.
    fn game_keys(&mut self, ctx: &egui::Context) {
        let keys = frame_keys(ctx)
            .into_iter()
            .filter(|k| !self.settings_key(k))
            .collect();
        let keys = engine_keys(self.client_keys(keys));
        self.keys_consumed = false;
        self.dispatch(ctx, keys);
    }

    /// Runs the keys that work the client's own view, and returns the rest. Zoom is the client's: the keys the
    /// engine binds to its zoom actions never reach it. In the 3D map Alt+Left and Alt+Right turn the camera,
    /// unless the engine binds those keys, and steps turn with the camera.
    fn client_keys(&mut self, keys: Vec<FrameKey>) -> Vec<FrameKey> {
        let actions = self.model.actions();
        let zoom = |k: &FrameKey| {
            let bound = actions.iter().find(|a| a.keys.contains(&k.token));
            bound
                .filter(|_| k.key.is_none())
                .and_then(|a| match a.id.as_str() {
                    "zoom_in" => Some(1),
                    "zoom_out" => Some(-1),
                    _ => None,
                })
        };
        let turning = self.iso.active(&self.display);
        let turn = |k: &FrameKey| {
            let (key, mods) = k.key?;
            let (name, way) = match key {
                egui::Key::ArrowLeft => ("LEFT", 1.0),
                egui::Key::ArrowRight => ("RIGHT", -1.0),
                _ => return None,
            };
            (turning && mods.alt && !self.model.key_bound(&format!("ALT+{name}"))).then_some(way)
        };
        // The engine's map, character sheet and inventory keys open the client's own windows, which leave the game
        // taking keys.
        let window = |k: &FrameKey| {
            let bound = |id: &&str| {
                k.key.is_none()
                    && actions
                        .iter()
                        .any(|a| a.id == *id && a.keys.contains(&k.token))
            };
            ["map"]
                .into_iter()
                .chain(self.game_layout.as_ref().map(|_| "client_settings"))
                .chain(PANELS.map(|(_, id)| id))
                .find(bound)
        };
        let opened = keys.iter().filter_map(window).collect::<Vec<_>>();
        let zooms = keys.iter().filter_map(zoom).sum();
        let turns = keys.iter().filter_map(turn).sum::<f32>();
        // In the 3D map a step goes the way its key points on the screen; it is sent as a key of the step it becomes.
        let camera = self.iso.camera;
        let bound = |token: &str| {
            let action = |token: &str| actions.iter().find(|a| a.keys.iter().any(|k| k == token));
            action(token).or_else(|| action(&keys::numpad(token)?))
        };
        let screen_step = |k: &FrameKey| {
            let step = camera.screen_step(&bound(&k.token)?.id)?;
            actions.iter().find(|a| a.id == step)?.keys.first().cloned()
        };
        let rest = keys
            .into_iter()
            .filter(|k| zoom(k).is_none() && turn(k).is_none() && window(k).is_none())
            .map(|k| match turning.then(|| screen_step(&k)).flatten() {
                Some(token) => FrameKey { token, ..k },
                None => k,
            })
            .collect();
        for id in opened {
            if id == "client_settings" {
                self.client_settings = !self.client_settings;
            } else if !self.toggle_panel(id) {
                self.world_map = match self.world_map {
                    Some(_) => None,
                    None => Some(WorldMap {
                        pan: Pos { x: 0, y: 0 },
                        drag: egui::Vec2::ZERO,
                        level: 0,
                    }),
                };
            }
        }
        self.display.zoom_by(zooms);
        self.iso.camera.orbit(turns * iso::TURN, 0.0);
        rest
    }

    /// Sends the keys. A key press is one step, as in the native game. Once the OS repeats the key, the step is
    /// held, not repeated: the engine walks until key up. Any other key is a screen-scoped affordance, which the
    /// engine queues behind the command in flight.
    fn dispatch(&mut self, ctx: &egui::Context, keys: Vec<String>) {
        let down = ctx.input(|i| {
            i.events.iter().rev().find_map(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    ..
                } => Some((*key, *repeat)),
                _ => None,
            })
        });
        let repeated = down.filter(|(_, repeat)| *repeat).map(|(key, _)| key);
        for key in keys {
            if repeated.is_some() && self.model.hold(&key) {
                self.walk_key = repeated;
                self.keys_consumed = true;
            } else {
                self.keys_consumed |= self.model.press(&key) || self.model.key_bound(&key);
            }
        }
    }

    /// The walk ends when the key that started it is up, or the window lost the keyboard (a key-up would never come).
    fn release_hold_when_up(&mut self, ctx: &egui::Context) {
        let walk_key = self.walk_key;
        if ctx.input(|i| !i.focused || walk_key.is_none_or(|k| !i.keys_down.contains(&k))) {
            self.walk_key = None;
            self.model.release_hold();
        }
    }
}

/// The engine's tokens of the keys the map forwards, typed text first.
fn engine_keys(keys: Vec<FrameKey>) -> Vec<String> {
    let (typed, named): (Vec<_>, Vec<_>) = keys.into_iter().partition(|k| k.key.is_none());
    typed.into_iter().chain(named).map(|k| k.token).collect()
}

/// The engine's name for a pressed key, with Ctrl and Shift folded in (`CTRL+S`, `BACKTAB`); typed characters
/// arrive as text instead, so a character key counts only with Ctrl.
fn key_name(key: egui::Key, mods: egui::Modifiers) -> Option<String> {
    use egui::Key as K;
    use keys::Key;
    const FUNCTION: [K; 15] = [
        K::F1,
        K::F2,
        K::F3,
        K::F4,
        K::F5,
        K::F6,
        K::F7,
        K::F8,
        K::F9,
        K::F10,
        K::F11,
        K::F12,
        K::F13,
        K::F14,
        K::F15,
    ];
    let base = match key {
        K::ArrowUp => Key::Up,
        K::ArrowDown => Key::Down,
        K::ArrowLeft => Key::Left,
        K::ArrowRight => Key::Right,
        K::Escape => Key::Escape,
        K::Enter => Key::Enter,
        K::Tab => Key::Tab,
        K::Backspace => Key::Backspace,
        K::Delete => Key::Delete,
        K::Home => Key::Home,
        K::End => Key::End,
        K::PageUp => Key::PageUp,
        K::PageDown => Key::PageDown,
        _ => match FUNCTION.iter().position(|k| *k == key) {
            Some(n) => Key::F(n as u8 + 1),
            None if mods.ctrl => {
                let mut chars = key.name().chars();
                match (chars.next(), chars.next()) {
                    (Some(only), None) => Key::Char(only.to_ascii_lowercase()),
                    _ => return None,
                }
            }
            None => return None,
        },
    };
    keys::name(
        base,
        keys::Mods {
            ctrl: mods.ctrl,
            shift: mods.shift,
        },
    )
}
