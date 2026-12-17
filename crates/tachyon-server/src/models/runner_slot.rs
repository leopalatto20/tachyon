use laravel::model::{BelongsTo, Faker, HasMany, IntoCreate, create, factory, model};
use laravel::prelude::Enum;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::{RunnerNode, WorkflowJob};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum RunnerSlotStatus {
    Idle,
    Busy,
    Draining,
    Offline,
}

#[model]
pub struct RunnerSlot {
    pub id: i64,
    pub runner_node_id: i64,
    pub slot_index: i32,
    pub name: String,
    #[default]
    pub status: RunnerSlotStatus,
    pub fencing_token: Option<String>,
    pub last_active_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub runner_node: BelongsTo<RunnerNode>,
    #[has_many]
    pub workflow_jobs: HasMany<WorkflowJob>,
}

#[factory(RunnerSlot)]
pub struct RunnerSlotFactory;

impl RunnerSlotFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<RunnerSlot> {
        let slot_index = fake.unique().number(0_i32..=100_000_i32);

        create!(RunnerSlot {
            runner_node: RunnerNode::factory(),
            slot_index,
            name: format!("slot-{slot_index}"),
            status: RunnerSlotStatus::Idle,
        })
    }

    pub fn busy(self) -> Self {
        self.state(|slot, _| slot.status(RunnerSlotStatus::Busy).last_active_at(laravel::now()))
    }

    pub fn draining(self) -> Self {
        self.state(|slot, _| slot.status(RunnerSlotStatus::Draining))
    }
}
