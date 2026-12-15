use laravel::config::Section;

#[derive(Clone, Section)]
pub struct RunnerConfig {
    /// Stable unique identifier for the local runner node row.
    #[env("TACHYON_LOCAL_NODE_KEY", default = "local")]
    pub local_node_key: String,

    /// Optional display name override for the local runner node (defaults to detected hostname).
    #[env("TACHYON_LOCAL_NODE_NAME")]
    pub local_node_name: Option<String>,

    /// Target number of runner slots to maintain on the local node.
    #[env("TACHYON_LOCAL_SLOTS", default = 2)]
    pub local_slots: u32,
}
