use laravel::db::Json;
use laravel::model::{Faker, HasMany, IntoCreate, create, factory, model};
use laravel::prelude::Enum;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use tachyon_shared::NodeStatus;

use crate::models::RunnerSlot;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum RunnerNodeStatus {
    Online,
    Draining,
    Offline,
}

impl From<RunnerNodeStatus> for NodeStatus {
    fn from(value: RunnerNodeStatus) -> Self {
        match value {
            RunnerNodeStatus::Online => Self::Online,
            RunnerNodeStatus::Draining => Self::Draining,
            RunnerNodeStatus::Offline => Self::Offline,
        }
    }
}

#[model]
pub struct RunnerNode {
    pub id: i64,
    pub node_key: String,
    pub name: String,
    pub hostname: String,
    #[default]
    pub is_local: bool,
    #[default]
    pub status: RunnerNodeStatus,
    pub os: String,
    pub arch: String,
    pub cpu_cores: i32,
    pub total_memory_bytes: i64,
    #[default]
    pub max_slots: i32,
    #[default]
    pub labels_json: Json<Vec<String>>,
    pub last_heartbeat_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[has_many]
    pub runner_slots: HasMany<RunnerSlot>,
}

#[factory(RunnerNode)]
pub struct RunnerNodeFactory;

impl RunnerNodeFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<RunnerNode> {
        let key = format!("node-{}", fake.unique().alphanumeric(8));

        create!(RunnerNode {
            node_key: key.clone(),
            name: key.clone(),
            hostname: format!("{key}.local"),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            cpu_cores: 4,
            total_memory_bytes: 8 * 1024 * 1024 * 1024_i64,
            max_slots: 2,
            labels_json: Json(vec!["self-hosted".to_string(), std::env::consts::OS.to_string()]),
            last_heartbeat_at: Some(laravel::now()),
        })
    }

    pub fn local(self) -> Self {
        self.state(|node, _| node.is_local(true))
    }

    pub fn draining(self) -> Self {
        self.state(|node, _| node.status(RunnerNodeStatus::Draining))
    }

    pub fn offline(self) -> Self {
        self.state(|node, _| node.status(RunnerNodeStatus::Offline))
    }
}
