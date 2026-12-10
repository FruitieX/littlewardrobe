use serde::{Deserialize, Serialize};
use ts_rs::TS;

// Unknown fields are dropped rather than rejected: backups and cached client
// state written before schema version 10 carry shopping-list collections.
#[derive(Clone, Debug, Default, Deserialize, Serialize, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/lib/api/")]
pub struct HouseholdState {
    #[serde(default)]
    pub garments: Vec<crate::clothing::Garment>,
    #[serde(default)]
    pub children: Vec<crate::clothing::Child>,
    #[serde(default)]
    pub locations: Vec<crate::clothing::StorageLocation>,
    #[serde(default)]
    pub sale_listings: Vec<crate::clothing::SaleListing>,
}

#[derive(Clone, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/lib/api/")]
pub struct Member {
    pub id: String,
    pub name: String,
    pub email: String,
    pub role: String,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/lib/api/")]
pub struct SessionInfo {
    pub user: Member,
    pub household_id: String,
    pub household_name: String,
    pub members: Vec<Member>,
    pub ai_enabled: bool,
    pub image_enabled: bool,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/lib/api/")]
pub struct Snapshot {
    pub revision: u32,
    pub state: HouseholdState,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export, export_to = "../../src/lib/api/")]
pub struct Change {
    pub collection: String,
    pub key: String,
    pub field: Option<String>,
    pub before: serde_json::Value,
    pub after: serde_json::Value,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(export, export_to = "../../src/lib/api/")]
pub enum Operation {
    Patch { changes: Vec<Change>, label: String },
    Undo { event_id: String },
    ResetHistory,
}

// Clients that queued changes offline before schema version 10 also send the
// shop they had selected, so unknown fields are ignored here.
#[derive(Clone, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/lib/api/")]
pub struct Mutation {
    pub id: String,
    pub operation: Operation,
}

#[derive(Clone, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/lib/api/")]
pub struct HistoryEvent {
    pub id: String,
    pub actor: String,
    pub kind: String,
    pub at: String,
    pub detail: serde_json::Value,
    pub undone: bool,
}
