//! The server's movement mode menu, as a dialog of the shared client.
use bn_client_egui::protocol::Screen;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;

/// The binding that opens the menu.
pub(super) const OPENER: &str = "open_movement";
/// The affordance that closes the menu without a choice.
pub(super) const CANCEL: &str = "movement:cancel";
/// The affordance that takes the row clicked or focused.
const CHOOSE: &str = "movement:choose";
const LIST: &str = "movement:modes";

#[derive(Deserialize)]
pub(super) struct Movement {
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

impl Movement {
    pub(super) fn action(&self, id: &str) -> Option<&Value> {
        let entry = self.entries.iter().find(|e| e.id == id)?;
        Some(&entry.action)
    }

    /// The id of the entry that `key` chooses.
    pub(super) fn entry_for_key(&self, key: &str) -> Option<&str> {
        let bound = |e: &&Entry| e.keys.iter().any(|k| k == key);
        self.entries.iter().find(bound).map(|e| e.id.as_str())
    }

    /// The screens while the menu is open: the dialog over the map, without which the game would be hidden.
    pub(super) fn screens(&self) -> io::Result<Vec<Screen>> {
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
            {"screen_id":"movement","kind":"movement","role":"dialog","title":self.prompt,
                "affordances":affordances,"focus":{"component_id":LIST,"row_id":self.selected},
                "root":{"kind":"list","id":LIST,"selection":"single","activate":CHOOSE,
                    "columns":[],"rows":rows,"total":self.entries.len()}}
        ]))?)
    }
}
