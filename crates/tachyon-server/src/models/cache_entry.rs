use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::prelude::Enum;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::Repository;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum CacheCompression {
    Zstd,
    Gzip,
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum CacheEntryStatus {
    Pending,
    Committed,
    Evicted,
}

#[model]
pub struct CacheEntry {
    pub id: i64,
    pub repository_id: i64,
    pub cache_key: String,
    pub cache_version: String,
    pub storage_path: String,
    #[default]
    pub size_bytes: i64,
    #[default]
    pub compression: CacheCompression,
    #[default]
    pub status: CacheEntryStatus,
    #[default]
    pub hit_count: i64,
    pub last_accessed_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub repository: BelongsTo<Repository>,
}

#[factory(CacheEntry)]
pub struct CacheEntryFactory;

impl CacheEntryFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<CacheEntry> {
        let key = format!("cargo-{}", fake.unique().alphanumeric(10));
        let version = fake.alphanumeric(16);

        create!(CacheEntry {
            repository: Repository::factory(),
            cache_key: key.clone(),
            cache_version: version.clone(),
            storage_path: format!("caches/{key}/{version}.tar.zst"),
            size_bytes: fake.number(1_024_i64..=10_485_760_i64),
        })
    }

    pub fn committed(self) -> Self {
        self.state(|entry, _| {
            entry
                .status(CacheEntryStatus::Committed)
                .last_accessed_at(laravel::now())
        })
    }

    pub fn evicted(self) -> Self {
        self.state(|entry, _| entry.status(CacheEntryStatus::Evicted))
    }
}
