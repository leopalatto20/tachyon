//! Live Docker integration tests for the Bollard task driver, warm cache mounts,
//! conditional Docker/BuildKit capability, and boot-time + periodic Orphan Reaper.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use app::actions::{BootstrapOptions, bootstrap_local_node_with, detect_host_hardware};
use app::config::docker::DockerConfig;
use app::models::{Repository, RunnerSlot, RunnerSlotStatus, WorkflowJob, WorkflowJobConclusion, WorkflowJobStatus};
use app::services::JobCancellationRegistry;
use app::services::docker::{
    BollardContainerDriver, BootFencer, CONTAINER_DOCKER_SOCKET_PATH, ContainerDriver, ContainerId, ContainerLabels,
    ContainerRunOutcome, ContainerSpec, DockerCapability, HOST_GATEWAY_EXTRA_HOST, LABEL_FENCING_TOKEN, LABEL_JOB_ID,
    LABEL_MANAGED_BY, LABEL_SLOT_ID, MANAGED_BY_VALUE, OrphanReaper, ReaperMode, ReaperOptions, ResourceLimits,
    StopOutcome, TargetPlatform, WarmCacheLayout, run_ephemeral_container, run_ephemeral_container_with_registry,
};
use app::support::{NonEmptyString, RunnerSlotId, WorkflowJobId};
use bollard::models::{ContainerCreateBody, HostConfig};
use bollard::query_parameters::InspectImageOptions;
use laravel::model::update;
use laravel::testing::prelude::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const TEST_IMAGE: &str = "tachyon-runner:local";

async fn connect_docker_or_skip() -> Option<BollardContainerDriver> {
    let driver = match BollardContainerDriver::connect_local() {
        Ok(driver) => driver,
        Err(err) => {
            if std::env::var("TACHYON_REQUIRE_DOCKER_TESTS").is_ok() {
                panic!("Docker client unavailable: {err}");
            }
            eprintln!("Skipping Docker integration test (client unavailable: {err})");
            return None;
        }
    };

    if let Err(err) = driver.ping().await {
        if std::env::var("TACHYON_REQUIRE_DOCKER_TESTS").is_ok() {
            panic!("Docker daemon unreachable: {err}");
        }
        eprintln!("Skipping Docker integration test (daemon unreachable: {err})");
        return None;
    }

    if let Err(err) = driver
        .client()
        .inspect_image(TEST_IMAGE, None::<InspectImageOptions>)
        .await
    {
        if std::env::var("TACHYON_REQUIRE_DOCKER_TESTS").is_ok() {
            panic!("Test runner image `{TEST_IMAGE}` unavailable: {err}");
        }
        eprintln!(
            "Skipping Docker integration test (image `{TEST_IMAGE}` unavailable; build with ./scripts/build-runner-image.sh: {err})"
        );
        return None;
    }

    Some(driver)
}

fn default_test_docker_config(buildkit_host: Option<&str>, use_host_socket: bool) -> DockerConfig {
    DockerConfig {
        socket_path: None,
        runner_image: TEST_IMAGE.to_owned(),
        warm_cache_root: "/tmp/tachyon-test-warm-cache".to_owned(),
        buildkit_host: buildkit_host.map(ToOwned::to_owned),
        use_host_socket,
        stop_grace_seconds: 5,
        host_memory_headroom_mb: 1024,
        pids_limit: 4096,
        cpu_shares: 1024,
        reaper_interval_seconds: 60,
        reaper_launch_grace_seconds: 30,
    }
}

fn test_node_key(prefix: &str) -> NonEmptyString {
    NonEmptyString::parse(&format!("{prefix}-{}", Uuid::new_v4().simple())).expect("non-empty node key")
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_secs() as i64
}

async fn container_exists(driver: &BollardContainerDriver, id: &ContainerId) -> bool {
    driver.client().inspect_container(id.as_str(), None).await.is_ok()
}

#[tokio::test]
async fn container_execution_mounts_warm_caches_enables_init_and_reaches_host_gateway() {
    let Some(driver) = connect_docker_or_skip().await else {
        return;
    };

    // Bind an ephemeral host HTTP listener to verify `host.docker.internal:host-gateway` reachability.
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
        .await
        .expect("bind host listener");
    let host_port = listener.local_addr().expect("listener addr").port();
    let server_task = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0_u8; 1024];
            let _ = stream.read(&mut buf).await;
            let response =
                "HTTP/1.1 200 OK\r\nContent-Length: 28\r\nConnection: close\r\n\r\ntachyon-container-ingress-ok";
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let cache_root = std::env::temp_dir().join(format!("tachyon-warm-cache-{}", Uuid::new_v4().simple()));
    let platform = TargetPlatform::linux_for_host();
    let layout = WarmCacheLayout::new(&cache_root, platform.clone());

    let fencer = BootFencer::new();
    let token = fencer.issue_lease_token();
    let node_key = test_node_key("warm-cache");
    let labels =
        ContainerLabels::new(RunnerSlotId::new(11), WorkflowJobId::new(101), token.clone()).with_node_key(node_key);

    let docker_config = default_test_docker_config(None, false);
    let hardware = detect_host_hardware();
    let resources = ResourceLimits::from_host_memory(hardware.total_memory_bytes, 2, &docker_config);

    let script = format!(
        r#"
set -euo pipefail
test "${{RUSTC_WRAPPER}}" = "sccache"
test "${{CARGO_HOME}}" = "/home/runner/.cargo"
test "${{SCCACHE_DIR}}" = "/home/runner/.cache/sccache"
test "${{RUNNER_TOOL_CACHE}}" = "/opt/hostedtoolcache"
test "${{PNPM_STORE_DIR}}" = "/home/runner/.cache/pnpm"
test "${{NPM_CONFIG_CACHE}}" = "/home/runner/.npm"
test "${{COMPOSER_CACHE_DIR}}" = "/home/runner/.cache/composer"
test "${{UV_CACHE_DIR}}" = "/home/runner/.cache/uv"
test "${{GOMODCACHE}}" = "/home/runner/go/pkg/mod"
printf 'warm-cargo' > "${{CARGO_HOME}}/marker.txt"
printf 'warm-sccache' > "${{SCCACHE_DIR}}/marker.txt"
printf 'warm-tool' > "${{RUNNER_TOOL_CACHE}}/marker.txt"
body="$(curl -fsS http://host.docker.internal:{host_port}/v1/cache/health)"
test "$body" = "tachyon-container-ingress-ok"
"#
    );

    let spec = ContainerSpec::new(NonEmptyString::parse(TEST_IMAGE).expect("image"), labels)
        .with_entrypoint(["/bin/bash", "-c"])
        .with_cmd([script])
        .with_warm_caches(layout.clone())
        .with_resources(resources)
        .with_docker_capability(DockerCapability::Disabled);

    let id = driver.create(&spec).await.expect("create container");

    // Inspect created container configuration before starting.
    let inspect = driver
        .client()
        .inspect_container(id.as_str(), None)
        .await
        .expect("inspect container");

    let host_config = inspect.host_config.expect("host_config");
    assert_eq!(host_config.init, Some(true), "HostConfig.init must be true");
    assert!(
        host_config
            .extra_hosts
            .as_deref()
            .unwrap_or_default()
            .contains(&HOST_GATEWAY_EXTRA_HOST.to_owned()),
        "HostConfig.extra_hosts must include host.docker.internal:host-gateway"
    );
    assert_eq!(host_config.cpu_shares, Some(1024));
    assert_eq!(host_config.pids_limit, Some(4096));
    assert!(host_config.memory.unwrap_or(0) > 0, "hard memory ceiling must be set");
    assert!(
        host_config.memory_reservation.unwrap_or(0) <= host_config.memory.unwrap_or(0),
        "soft memory reservation must not exceed hard ceiling"
    );

    let binds = host_config.binds.as_deref().unwrap_or_default();
    assert_eq!(binds.len(), 8, "expected 8 arch-scoped warm cache binds");
    for expected in layout.bind_specs() {
        assert!(binds.contains(&expected), "missing expected bind {expected}");
    }

    let container_labels = inspect.config.and_then(|cfg| cfg.labels).unwrap_or_default();
    assert_eq!(
        container_labels.get(LABEL_MANAGED_BY).map(String::as_str),
        Some(MANAGED_BY_VALUE)
    );
    assert_eq!(container_labels.get(LABEL_SLOT_ID).map(String::as_str), Some("11"));
    assert_eq!(container_labels.get(LABEL_JOB_ID).map(String::as_str), Some("101"));
    assert_eq!(
        container_labels.get(LABEL_FENCING_TOKEN).map(String::as_str),
        Some(token.as_str())
    );

    driver.start(&id).await.expect("start container");
    let exit = driver.wait(&id).await.expect("wait container");
    assert!(exit.succeeded(), "container exited with {exit:?}");

    // Verify warm bind-mount persistence on the host under `<root>/<os>-<arch>/...`.
    let arch_dir = cache_root.join(platform.slug());
    assert_eq!(
        std::fs::read_to_string(arch_dir.join("cargo/marker.txt")).expect("cargo marker"),
        "warm-cargo"
    );
    assert_eq!(
        std::fs::read_to_string(arch_dir.join("sccache/marker.txt")).expect("sccache marker"),
        "warm-sccache"
    );
    assert_eq!(
        std::fs::read_to_string(arch_dir.join("toolcache/marker.txt")).expect("toolcache marker"),
        "warm-tool"
    );

    // Idempotent removal: first call removes, second call treats 404 as Ok.
    driver.remove(&id).await.expect("first remove");
    assert!(!container_exists(&driver, &id).await);
    driver.remove(&id).await.expect("second idempotent remove");

    let _ = server_task.await;
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[tokio::test]
async fn cancellation_escalates_sigterm_to_sigkill_and_removes_anonymous_volumes() {
    let Some(driver) = connect_docker_or_skip().await else {
        return;
    };

    let fencer = BootFencer::new();
    let node_key = test_node_key("cancel-test");

    // Part A: Graceful SIGTERM via JobCancellationRegistry.
    let cancellations = JobCancellationRegistry::new();
    let graceful_job_id = WorkflowJobId::new(201);
    let graceful_labels = ContainerLabels::new(RunnerSlotId::new(21), graceful_job_id, fencer.issue_lease_token())
        .with_node_key(node_key.clone());

    let graceful_spec = ContainerSpec::new(NonEmptyString::parse(TEST_IMAGE).expect("image"), graceful_labels)
        .with_entrypoint(["/bin/bash", "-c"])
        .with_cmd(["trap 'exit 0' TERM; while true; do sleep 0.1; done"])
        .with_stop_grace_period(Duration::from_secs(5));

    let cancel_trigger = cancellations.clone();
    let trigger_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(cancel_trigger.cancel(graceful_job_id.get()));
    });

    let graceful_outcome = run_ephemeral_container_with_registry(&driver, &graceful_spec, &cancellations)
        .await
        .expect("graceful cancellation run");
    let _ = trigger_task.await;
    assert_eq!(
        graceful_outcome,
        ContainerRunOutcome::Cancelled {
            stop: StopOutcome::Graceful
        }
    );
    assert!(!cancellations.is_registered(graceful_job_id.get()));

    // Part B: SIGTERM ignored -> escalates to SIGKILL after grace period.
    let force_token = CancellationToken::new();
    let force_labels = ContainerLabels::new(
        RunnerSlotId::new(22),
        WorkflowJobId::new(202),
        fencer.issue_lease_token(),
    )
    .with_node_key(node_key.clone());

    let force_spec = ContainerSpec::new(NonEmptyString::parse(TEST_IMAGE).expect("image"), force_labels)
        .with_entrypoint(["/bin/bash", "-c"])
        .with_cmd(["trap '' TERM; while true; do sleep 0.2; done"])
        .with_stop_grace_period(Duration::from_secs(1));

    let force_trigger = force_token.clone();
    let force_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        force_trigger.cancel();
    });

    let force_outcome = run_ephemeral_container(&driver, &force_spec, force_token)
        .await
        .expect("forced cancellation run");
    let _ = force_task.await;
    assert_eq!(
        force_outcome,
        ContainerRunOutcome::Cancelled {
            stop: StopOutcome::ForcedSigkill
        }
    );

    // Part C: Forced removal also deletes anonymous volumes and is idempotent on 404.
    let anon_labels = ContainerLabels::new(
        RunnerSlotId::new(23),
        WorkflowJobId::new(203),
        fencer.issue_lease_token(),
    )
    .with_node_key(node_key);

    let created = driver
        .client()
        .create_container(
            None,
            ContainerCreateBody {
                image: Some(TEST_IMAGE.to_owned()),
                entrypoint: Some(vec!["/bin/bash".to_owned(), "-c".to_owned()]),
                cmd: Some(vec!["sleep 60".to_owned()]),
                volumes: Some(vec!["/anon-test-vol".to_owned()]),
                labels: Some(anon_labels.to_docker_labels()),
                host_config: Some(HostConfig {
                    init: Some(true),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect("create container with anonymous volume");
    let anon_id = ContainerId::parse(&created.id).expect("container id");

    let inspect = driver
        .client()
        .inspect_container(anon_id.as_str(), None)
        .await
        .expect("inspect anon container");
    let volume_name = inspect
        .mounts
        .unwrap_or_default()
        .into_iter()
        .find(|m| m.destination.as_deref() == Some("/anon-test-vol"))
        .and_then(|m| m.name)
        .expect("anonymous volume name");

    driver.start(&anon_id).await.expect("start anon container");
    driver.remove(&anon_id).await.expect("force remove container + volume");
    driver.remove(&anon_id).await.expect("idempotent second remove");

    assert!(!container_exists(&driver, &anon_id).await);
    assert!(
        driver.client().inspect_volume(&volume_name).await.is_err(),
        "anonymous volume {volume_name} must be removed by remove(force=true, v=true)"
    );
}

#[laravel::test]
async fn conditional_docker_capability_is_gated_by_repository_docker_enabled(_app: Application) -> laravel::Result<()> {
    let Some(driver) = connect_docker_or_skip().await else {
        return Ok(());
    };

    let repo_disabled = Repository::factory().create().await?;
    let repo_enabled = Repository::factory().with_docker().create().await?;
    assert!(!repo_disabled.docker_enabled);
    assert!(repo_enabled.docker_enabled);

    let fencer = BootFencer::new();
    let node_key = test_node_key("docker-cap");

    // 1. Host socket mode: disabled repo gets neither socket nor env; enabled repo gets socket + DOCKER_HOST.
    let host_socket_config = default_test_docker_config(None, false);
    let disabled_cap = DockerCapability::from_repository(&repo_disabled, &host_socket_config);
    let enabled_socket_cap = DockerCapability::from_repository(&repo_enabled, &host_socket_config);
    assert_eq!(disabled_cap, DockerCapability::Disabled);
    assert!(matches!(enabled_socket_cap, DockerCapability::HostSocket { .. }));

    let disabled_spec = ContainerSpec::new(
        NonEmptyString::parse(TEST_IMAGE).expect("image"),
        ContainerLabels::new(
            RunnerSlotId::new(31),
            WorkflowJobId::new(301),
            fencer.issue_lease_token(),
        )
        .with_node_key(node_key.clone()),
    )
    .with_docker_capability(disabled_cap);

    let disabled_id = driver.create(&disabled_spec).await.expect("create disabled container");
    let disabled_inspect = driver
        .client()
        .inspect_container(disabled_id.as_str(), None)
        .await
        .expect("inspect disabled");
    let disabled_binds = disabled_inspect.host_config.and_then(|hc| hc.binds).unwrap_or_default();
    let disabled_env = disabled_inspect.config.and_then(|c| c.env).unwrap_or_default();
    assert!(disabled_binds.iter().all(|b| !b.contains(CONTAINER_DOCKER_SOCKET_PATH)));
    assert!(disabled_env.iter().all(|e| !e.starts_with("DOCKER_HOST=")));
    assert!(disabled_env.iter().all(|e| !e.starts_with("BUILDKIT_HOST=")));
    driver.remove(&disabled_id).await.expect("cleanup disabled");

    let socket_spec = ContainerSpec::new(
        NonEmptyString::parse(TEST_IMAGE).expect("image"),
        ContainerLabels::new(
            RunnerSlotId::new(32),
            WorkflowJobId::new(302),
            fencer.issue_lease_token(),
        )
        .with_node_key(node_key.clone()),
    )
    .with_docker_capability(enabled_socket_cap);

    let socket_id = driver.create(&socket_spec).await.expect("create socket container");
    let socket_inspect = driver
        .client()
        .inspect_container(socket_id.as_str(), None)
        .await
        .expect("inspect socket");
    let socket_binds = socket_inspect.host_config.and_then(|hc| hc.binds).unwrap_or_default();
    let socket_env = socket_inspect.config.and_then(|c| c.env).unwrap_or_default();
    assert!(socket_binds.iter().any(|b| b.ends_with(CONTAINER_DOCKER_SOCKET_PATH)));
    assert!(socket_env.contains(&format!("DOCKER_HOST=unix://{CONTAINER_DOCKER_SOCKET_PATH}")));
    driver.remove(&socket_id).await.expect("cleanup socket");

    // 2. BuildKit mode: enabled repo gets BUILDKIT_HOST and NO raw docker.sock mount.
    let buildkit_config = default_test_docker_config(Some("tcp://127.0.0.1:1234"), false);
    assert_eq!(
        DockerCapability::from_repository(&repo_disabled, &buildkit_config),
        DockerCapability::Disabled
    );
    let buildkit_cap = DockerCapability::from_repository(&repo_enabled, &buildkit_config);
    assert!(matches!(buildkit_cap, DockerCapability::BuildKit { .. }));

    let buildkit_spec = ContainerSpec::new(
        NonEmptyString::parse(TEST_IMAGE).expect("image"),
        ContainerLabels::new(
            RunnerSlotId::new(33),
            WorkflowJobId::new(303),
            fencer.issue_lease_token(),
        )
        .with_node_key(node_key),
    )
    .with_docker_capability(buildkit_cap);

    let buildkit_id = driver.create(&buildkit_spec).await.expect("create buildkit container");
    let buildkit_inspect = driver
        .client()
        .inspect_container(buildkit_id.as_str(), None)
        .await
        .expect("inspect buildkit");
    let buildkit_binds = buildkit_inspect.host_config.and_then(|hc| hc.binds).unwrap_or_default();
    let buildkit_env = buildkit_inspect.config.and_then(|c| c.env).unwrap_or_default();
    assert!(buildkit_binds.iter().all(|b| !b.contains(CONTAINER_DOCKER_SOCKET_PATH)));
    assert!(buildkit_env.contains(&"BUILDKIT_HOST=tcp://127.0.0.1:1234".to_owned()));
    driver.remove(&buildkit_id).await.expect("cleanup buildkit");

    Ok(())
}

#[laravel::test]
async fn orphan_reaper_boot_and_periodic_cleanup_preserves_active_fenced_leases(
    _app: Application,
) -> laravel::Result<()> {
    let Some(driver) = connect_docker_or_skip().await else {
        return Ok(());
    };

    let node_key = test_node_key("reaper");
    let bootstrap = bootstrap_local_node_with(&BootstrapOptions {
        node_key: node_key.as_str().to_owned(),
        node_name: Some("reaper-test-node".to_owned()),
        target_slots: 3,
    })
    .await?;
    assert_eq!(bootstrap.slots.len(), 3);

    let mut slot_running_orphan = bootstrap.slots[0].clone();
    let mut slot_created_orphan = bootstrap.slots[1].clone();
    let mut slot_active = bootstrap.slots[2].clone();

    update!(slot_running_orphan {
        status: RunnerSlotStatus::Busy,
        last_active_at: Some(laravel::now()),
    })
    .await?;
    update!(slot_created_orphan {
        status: RunnerSlotStatus::Busy,
        last_active_at: Some(laravel::now()),
    })
    .await?;
    update!(slot_active {
        status: RunnerSlotStatus::Busy,
        last_active_at: Some(laravel::now()),
    })
    .await?;

    let mut active_job = WorkflowJob::factory().in_progress().create().await?;
    update!(active_job {
        runner_slot_id: Some(slot_active.id),
    })
    .await?;

    // Simulated prior boot containers (both running and pre-start `created`).
    let prior_boot = BootFencer::with_boot_id(format!("prior-{}", Uuid::new_v4().simple()));
    let orphan_running_spec = ContainerSpec::new(
        NonEmptyString::parse(TEST_IMAGE).expect("image"),
        ContainerLabels::new(
            RunnerSlotId::new(slot_running_orphan.id),
            WorkflowJobId::new(9001),
            prior_boot.issue_lease_token(),
        )
        .with_node_key(node_key.clone()),
    )
    .with_entrypoint(["/bin/bash", "-c"])
    .with_cmd(["sleep 300"]);
    let orphan_running_id = driver
        .create(&orphan_running_spec)
        .await
        .expect("create running orphan");
    driver.start(&orphan_running_id).await.expect("start running orphan");

    let orphan_created_spec = ContainerSpec::new(
        NonEmptyString::parse(TEST_IMAGE).expect("image"),
        ContainerLabels::new(
            RunnerSlotId::new(slot_created_orphan.id),
            WorkflowJobId::new(9002),
            prior_boot.issue_lease_token(),
        )
        .with_node_key(node_key.clone()),
    )
    .with_entrypoint(["/bin/bash", "-c"])
    .with_cmd(["sleep 300"]);
    let orphan_created_id = driver
        .create(&orphan_created_spec)
        .await
        .expect("create pre-start orphan");

    // Active fenced container belonging to the current server boot.
    let current_boot = BootFencer::with_boot_id(format!("current-{}", Uuid::new_v4().simple()));
    let active_token = current_boot.issue_lease_token();
    current_boot.register_lease(
        RunnerSlotId::new(slot_active.id),
        WorkflowJobId::new(active_job.id),
        active_token.clone(),
    );
    let active_spec = ContainerSpec::new(
        NonEmptyString::parse(TEST_IMAGE).expect("image"),
        ContainerLabels::new(
            RunnerSlotId::new(slot_active.id),
            WorkflowJobId::new(active_job.id),
            active_token.clone(),
        )
        .with_node_key(node_key.clone()),
    )
    .with_entrypoint(["/bin/bash", "-c"])
    .with_cmd(["sleep 300"]);
    let active_container_id = driver.create(&active_spec).await.expect("create active container");
    driver
        .start(&active_container_id)
        .await
        .expect("start active container");

    let reaper = OrphanReaper::new(
        driver.clone(),
        current_boot.clone(),
        ReaperOptions {
            node_key: node_key.as_str().to_owned(),
            launch_grace: Duration::from_secs(30),
        },
    );

    // 1. Boot-time reconciliation removes both prior-boot orphans (running + created) and resets their slots,
    // while preserving the active fenced lease.
    let boot_report = reaper.reconcile(ReaperMode::Boot).await.expect("boot reconcile");
    assert!(boot_report.removed_containers.contains(&orphan_running_id));
    assert!(boot_report.removed_containers.contains(&orphan_created_id));
    assert!(!boot_report.removed_containers.contains(&active_container_id));
    assert_eq!(boot_report.preserved_active_containers, 1);
    assert_eq!(boot_report.preserved_busy_slots, 1);
    assert!(
        boot_report
            .reset_slots
            .contains(&RunnerSlotId::new(slot_running_orphan.id))
    );
    assert!(
        boot_report
            .reset_slots
            .contains(&RunnerSlotId::new(slot_created_orphan.id))
    );
    assert!(!boot_report.reset_slots.contains(&RunnerSlotId::new(slot_active.id)));

    assert!(!container_exists(&driver, &orphan_running_id).await);
    assert!(!container_exists(&driver, &orphan_created_id).await);
    assert!(container_exists(&driver, &active_container_id).await);

    assert_eq!(
        RunnerSlot::find(slot_running_orphan.id).await?.expect("slot 0").status,
        RunnerSlotStatus::Idle
    );
    assert_eq!(
        RunnerSlot::find(slot_created_orphan.id).await?.expect("slot 1").status,
        RunnerSlotStatus::Idle
    );
    assert_eq!(
        RunnerSlot::find(slot_active.id).await?.expect("slot 2").status,
        RunnerSlotStatus::Busy
    );

    // 2. Periodic reconciliation respects the launch grace window for newly created current-boot containers,
    // then reaps them once past the grace window.
    let dangling_created_spec = ContainerSpec::new(
        NonEmptyString::parse(TEST_IMAGE).expect("image"),
        ContainerLabels::new(
            RunnerSlotId::new(slot_running_orphan.id),
            WorkflowJobId::new(9003),
            current_boot.issue_lease_token(),
        )
        .with_node_key(node_key.clone()),
    )
    .with_entrypoint(["/bin/bash", "-c"])
    .with_cmd(["sleep 300"]);
    let dangling_created_id = driver
        .create(&dangling_created_spec)
        .await
        .expect("create dangling container");

    let within_grace = reaper
        .reconcile_at(ReaperMode::Periodic, now_unix())
        .await
        .expect("periodic reconcile within grace");
    assert!(!within_grace.removed_containers.contains(&dangling_created_id));
    assert!(container_exists(&driver, &dangling_created_id).await);

    let past_grace = reaper
        .reconcile_at(ReaperMode::Periodic, now_unix() + 120)
        .await
        .expect("periodic reconcile past grace");
    assert!(past_grace.removed_containers.contains(&dangling_created_id));
    assert!(!past_grace.removed_containers.contains(&active_container_id));
    assert!(!container_exists(&driver, &dangling_created_id).await);
    assert!(container_exists(&driver, &active_container_id).await);

    // 3. Once the DB job completes and the in-process lease is released, periodic reconciliation
    // reaps the abandoned container and resets the stuck Busy slot back to Idle.
    update!(active_job {
        status: WorkflowJobStatus::Completed,
        conclusion: Some(WorkflowJobConclusion::Success),
        completed_at: Some(laravel::now()),
    })
    .await?;
    assert!(current_boot.release_lease_if_matches(RunnerSlotId::new(slot_active.id), &active_token));

    let final_reap = reaper
        .reconcile_at(ReaperMode::Periodic, now_unix() + 120)
        .await
        .expect("final periodic reconcile");
    assert!(final_reap.removed_containers.contains(&active_container_id));
    assert!(final_reap.reset_slots.contains(&RunnerSlotId::new(slot_active.id)));
    assert!(!container_exists(&driver, &active_container_id).await);
    assert_eq!(
        RunnerSlot::find(slot_active.id).await?.expect("slot 2").status,
        RunnerSlotStatus::Idle
    );

    Ok(())
}
