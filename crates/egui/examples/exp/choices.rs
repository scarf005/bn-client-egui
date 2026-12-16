//! A menu of commands the server offers, as a dialog of the shared client.
use bn_client_egui::protocol::Screen;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;

/// The screen of the movement mode menu.
pub(super) const MOVEMENT: &str = "movement";
/// The screen of the menu of things to eat.
pub(super) const CONSUME: &str = "consume";
/// The screen of the menu that ends a game.
pub(super) const GAME_OVER: &str = "game_over";
/// The affordance that closes a menu without a choice.
pub(super) const CANCEL: &str = "choices:cancel";
/// The affordance that takes the row clicked or focused.
const CHOOSE: &str = "choices:choose";
const LIST: &str = "choices:entries";

#[derive(Deserialize)]
pub(super) struct Choices {
    prompt: String,
    /// The id of the entry the menu opens on.
    selected: String,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    name: String,
    keys: Vec<String>,
    /// What to submit, as the server wrote it.
    action: Value,
}

impl Choices {
    pub(super) fn action(&self, id: &str) -> Option<&Value> {
        let entry = self.entries.iter().find(|e| e.id == id)?;
        Some(&entry.action)
    }

    /// The id of the entry that `key` chooses.
    pub(super) fn entry_for_key(&self, key: &str) -> Option<&str> {
        let bound = |e: &&Entry| e.keys.iter().any(|k| k == key);
        self.entries.iter().find(bound).map(|e| e.id.as_str())
    }

    /// The screens while the menu is open: the dialog `id` over the map, without which the game would be
    /// hidden. The shared client keeps the focus and the place of a dialog by that id.
    pub(super) fn screens(&self, id: &str) -> io::Result<Vec<Screen>> {
        let rows: Vec<_> = self
            .entries
            .iter()
            .map(|e| {
                json!({
                    "id":e.id,"label":e.name,"description":"","denial":"","hotkey":e.keys.first(),
                    "enabled":true,"selectable":true,"selected":e.id == self.selected,"columns":[],
                    "affordance":e.id
                })
            })
            .collect();
        // Each entry is also an affordance, which takes all of its keys. A row shows only the first.
        let mut affordances: Vec<_> = self
            .entries
            .iter()
            .map(|e| {
                json!({"id":e.id,"label":e.name,"keys":e.keys,"enabled":true,"expect":"screen"})
            })
            .collect();
        affordances.push(json!({
            "id":CHOOSE,"label":"","keys":[],"enabled":true,"expect":"boundary",
            "args":{"row":{"component_id":LIST}}
        }));
        affordances.push(json!({
            "id":CANCEL,"label":"","keys":[],"enabled":true,"expect":"screen","role":"cancel"
        }));
        Ok(serde_json::from_value(json!([
            {"screen_id":"map","role":"map","root":null,"affordances":[]},
            {"screen_id":id,"kind":id,"role":"dialog","title":self.prompt,
                "affordances":affordances,"focus":{"component_id":LIST,"row_id":self.selected},
                "root":{"kind":"list","id":LIST,"selection":"single","activate":CHOOSE,
                    "columns":[],"rows":rows,"total":self.entries.len()}}
        ]))?)
    }
}
