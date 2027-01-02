//! The server as one process: everything a node does, started in the order it depends on.

use std::sync::Arc;
use std::time::Duration;

use ister_api::app::{App, BurnInSupport, ServerMeta};
use ister_api::media_access::LibraryMediaAccess;
use ister_api::gql::transport::{self, AllowedOrigins, GraphqlState};
use ister_config::Config;
use ister_core::activity::{self, NodeActivityRegistry};
use ister_core::db::DatabaseSettings;
use ister_core::ffmpeg::Ffmpeg;
use ister_core::messaging::{Broker, BrokerSettings, Consumers, DeadLetters, MessageSender, RetryPolicy};
use ister_core::schedule::Scheduler;
use ister_core::status::{self, ClusterStatus, StatusPublisher};
use ister_domain::library_access::LibraryAccess;
use ister_domain::maintenance::ScheduledFailures;
use ister_node::NodeTokenManager;
use ister_playback::sharing::PlaybackSharing;
use ister_search::{Languages, SearchIndexService, SearchQueryService, TypesenseClient, TypesenseProperties};
use ister_storage::config::S3Properties;
use ister_storage::registry::ObjectStoreRegistry;
use ister_web::jwt::JwtVerifier;
use ister_web::middleware::AuthState;
use ister_web::server::{self, ServerSettings};
use ister_wire::EventType;
use ister_wire::messages::NodeFacts;
use ister_standalone::Standalone;
use sqlx::PgPool;

use crate::management::{self, Health};
use crate::startup::StartupTasks;

/// What the parts of the server are built from.
pub struct Foundation {
    pub config: Arc<Config>,
    pub pool: PgPool,
    pub broker: Broker,
    pub sender: MessageSender,
    pub node_name: String,
    pub ffmpeg: Arc<Ffmpeg>,
    /// The S3 connections of `app.ister.s3.connections`.
    pub stores: Arc<ObjectStoreRegistry>,
}

/// Runs until the process is asked to stop.
pub async fn run(base: Config) -> anyhow::Result<()> {
    // A computer that joined a cluster is no node: it only runs FFmpeg for one.
    if ister_agent::is_agent(&base)? {
        let with_stdin = base.bool_or(ister_agent::worker::STOP_WITH_STDIN, false)?;
        return ister_agent::worker::run(&base, shutdown_signal(with_stdin)).await;
    }
    // A server that runs alone brings its own database, which outlives a change of settings.
    let standalone = match ister_standalone::is_enabled(&base)? {
        true => Some(Standalone::start(&base).await?),
        false => None,
    };
    let result = async {
        loop {
            let mut config = base.clone();
            if let Some(standalone) = &standalone {
                standalone.configure(&mut config)?;
            }
            if ister_idp::is_enabled(&config)? {
                ister_idp::point_at_self(&mut config)?;
            }
            let stop_with_stdin = standalone.is_some() && config.bool_or(ister_standalone::STOP_WITH_STDIN, false)?;
            match serve(Arc::new(config), standalone.as_ref(), stop_with_stdin).await? {
                Ended::Stop => return Ok(()),
                Ended::Restart => tracing::info!("Starting anew"),
            }
        }
    }
    .await;
    if let Some(standalone) = standalone {
        standalone.stop().await;
    }
    result
}

/// Why the server stopped serving.
enum Ended {
    /// It was asked to stop.
    Stop,
    /// Its settings changed, and it is to start again with them.
    Restart,
}

async fn serve(config: Arc<Config>, standalone: Option<&Standalone>, stop_with_stdin: bool) -> anyhow::Result<Ended> {
    let node_name = config.string("app.ister.server.name")?;
    tracing::info!("Starting Ister server, node {node_name}");

    let ffmpeg = Arc::new(Ffmpeg::from_config(&config)?);
    ffmpeg.check_version(&config)?;

    let pool = DatabaseSettings::from_config(&config)?.pool();
    let broker = match standalone {
        Some(standalone) => {
            let applied = ister_standalone::migrate::migrate(&pool).await?;
            if applied > 0 {
                tracing::info!("Applied {applied} migration(s)");
            }
            let broker = Broker::local();
            if let Some(local) = broker.as_local() {
                match local.restore(&standalone.queue_file()) {
                    Ok(0) => {}
                    Ok(count) => tracing::info!("{count} message(s) were waiting when the server last stopped"),
                    Err(error) => tracing::warn!("The messages that waited at the last stop cannot be read: {error}"),
                }
            }
            broker
        }
        None => Broker::new(&BrokerSettings::from_config(&config)?),
    };
    let sender = MessageSender::new(broker.clone());
    let stores = Arc::new(ObjectStoreRegistry::new(&S3Properties::from_config(&config)?)?);
    let foundation = Foundation { config: config.clone(), pool, broker, sender, node_name, ffmpeg, stores };

    // The node, its libraries and its directories exist before anything consumes or serves.
    let node = StartupTasks::from_config(&config, foundation.pool.clone())?.run().await?;
    tracing::info!("Node {} is known as {}", node.name, node.id);

    let status = Arc::new(ClusterStatus::default());
    let activity = Arc::new(NodeActivityRegistry::default());
    let mut scheduler = Scheduler::new();
    observe_failures(&mut scheduler, &foundation);

    let tokens = Arc::new(NodeTokenManager::start(foundation.pool.clone()).await?);
    {
        let tokens = tokens.clone();
        scheduler.fixed_delay("NodeTokenManager.refresh", ister_node::REFRESH_INTERVAL, ister_node::REFRESH_INTERVAL, move || {
            let tokens = tokens.clone();
            async move { Ok(tokens.refresh().await?) }
        });
    }

    let search_index = Arc::new(SearchIndexService::from_config(foundation.pool.clone(), &config)?);
    search_index.initialize().await;

    let mut consumers = Consumers::new(
        foundation.broker.clone(),
        foundation.sender.clone(),
        foundation.node_name.clone(),
        RetryPolicy::from_config(&config)?,
    );
    consumers.track(activity.clone());
    consumers.disable(disabled_events(&config)?);
    let concurrency: usize = config.parse_or("spring.rabbitmq.listener.simple.concurrency", "number", 3)?;
    let worker = ister_worker::WorkerDeps::from_config(
        &config,
        foundation.pool.clone(),
        foundation.sender.clone(),
        foundation.stores.clone(),
    )?;
    ister_worker::schedule(&worker, &mut scheduler).map_err(anyhow::Error::msg)?;
    ister_worker::at_startup(&worker).await?;
    let computers = ister_agent::Hub::new();
    let transcoder = ister_transcoder::TranscoderDeps::from_config(
        &config,
        foundation.pool.clone(),
        foundation.broker.clone(),
        foundation.sender.clone(),
        status.clone(),
        foundation.stores.clone(),
        tokens.clone(),
        foundation.ffmpeg.clone(),
        // FFmpeg runs on a computer that joined the cluster when one is free, and here
        // otherwise.
        Some(&{
            let computers = computers.clone();
            move |here| Arc::new(ister_agent::RemoteFirst::new(here, computers.clone())) as _
        }),
    )?;
    ister_transcoder::schedule(&transcoder, &mut scheduler).map_err(anyhow::Error::msg)?;
    let disk = ister_disk::DiskDeps::from_config(
        config.clone(),
        foundation.pool.clone(),
        foundation.sender.clone(),
        foundation.stores.clone(),
        tokens.clone(),
    )?;
    ister_disk::schedule(&disk, &mut scheduler).map_err(anyhow::Error::msg)?;
    let mut all = ister_search::listeners(search_index, concurrency);
    all.extend(ister_disk::listeners(&disk));
    all.extend(ister_worker::listeners(&worker));
    all.extend(ister_transcoder::listeners(&transcoder));
    for listener in all {
        consumers.add(listener);
    }
    for queue in ister_transcoder::declared_queues(&transcoder) {
        consumers.declare(queue);
    }
    consumers.declare_all().await?;
    let queue_names = consumers.queue_names();

    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(status::run_listener(foundation.broker.clone(), status.clone()));
    tasks.spawn(status::poll_queue_depths(
        foundation.broker.clone(),
        foundation.sender.clone(),
        foundation.node_name.clone(),
        queue_names,
    ));
    let looked = crate::node_facts::Looked::from_config(&config)?;
    tasks.spawn(looked.clone().keep_fresh(foundation.pool.clone(), foundation.node_name.clone()));
    tasks.spawn(activity::publish_loop(
        activity,
        foundation.sender.clone(),
        foundation.node_name.clone(),
        facts(&foundation, looked),
    ));
    tasks.spawn(consumers.run());
    let jobs = scheduler.start();
    if standalone.is_some() {
        scan_libraries(&foundation).await;
    }

    let settings = ServerSettings::from_config(&config)?;
    let restart = Arc::new(tokio::sync::Notify::new());
    // The paths only a server that runs alone has, behind the same door as the others.
    let own = standalone.map(|standalone| {
        ister_standalone::settings::routes(ister_standalone::settings::SettingsState {
            file: standalone.settings_file(),
            restart: restart.clone(),
        })
    });
    let joined = ister_agent::routes(Arc::new(ister_agent::Agents { pool: foundation.pool.clone(), hub: computers }));
    let own = Some(match own {
        Some(own) => own.merge(joined),
        None => joined,
    });
    let api = api(&foundation, status, &settings, transcoder.clone(), disk.clone(), own)?;
    let health = Health { pool: foundation.pool.clone(), broker: foundation.broker.clone() };
    let (stop, _) = tokio::sync::broadcast::channel::<()>(1);
    let stopped = |stop: &tokio::sync::broadcast::Sender<()>| {
        let mut stop = stop.subscribe();
        async move {
            let _ = stop.recv().await;
        }
    };
    let mut serving = tokio::spawn(server::serve(api, settings.address, settings.port, stopped(&stop)));
    let mut managing = tokio::spawn(server::serve(
        management::routes(health),
        settings.management_address,
        settings.management_port,
        stopped(&stop),
    ));

    // A port that is taken ends the server at once, instead of leaving it running unreachable.
    let mut failure = None;
    let mut ended = Ended::Stop;
    tokio::select! {
        () = shutdown_signal(stop_with_stdin) => {}
        () = restart.notified() => ended = Ended::Restart,
        ended = &mut serving => failure = Some(ended_early("API", ended)),
        ended = &mut managing => failure = Some(ended_early("management", ended)),
    }
    tracing::info!("Stopping: letting the requests under way finish");
    let _ = stop.send(());
    let _ = tokio::time::timeout(Duration::from_secs(30), async {
        if !serving.is_finished() {
            let _ = (&mut serving).await;
        }
        if !managing.is_finished() {
            let _ = (&mut managing).await;
        }
    })
    .await;
    for job in jobs {
        job.abort();
    }
    ister_transcoder::shut_down(&transcoder).await;
    tasks.shutdown().await;
    // After the consumers: what they were working on is back in its queue by now.
    if let (Some(standalone), Some(local)) = (standalone, foundation.broker.as_local())
        && let Err(error) = local.save(&standalone.queue_file())
    {
        tracing::warn!("The messages that are waiting could not be kept for the next start: {error}");
    }
    foundation.pool.close().await;
    match failure {
        Some(failure) => Err(failure),
        None => Ok(ended),
    }
}

fn ended_early(what: &str, ended: Result<std::io::Result<()>, tokio::task::JoinError>) -> anyhow::Error {
    match ended {
        Ok(Ok(())) => anyhow::anyhow!("the {what} server stopped by itself"),
        Ok(Err(error)) => anyhow::Error::from(error).context(format!("the {what} server cannot listen")),
        Err(error) => anyhow::Error::from(error).context(format!("the {what} server failed")),
    }
}

/// A scheduled job that failed is put where an administrator sees it.
fn observe_failures(scheduler: &mut Scheduler, foundation: &Foundation) {
    let failures = Arc::new(ScheduledFailures::default());
    let (pool, node_name) = (foundation.pool.clone(), foundation.node_name.clone());
    scheduler.observe(Arc::new(move |task, result| {
        let (failures, pool, node_name) = (failures.clone(), pool.clone(), node_name.clone());
        // The result is borrowed for the call only; what is recorded is its text.
        let result = match result {
            Ok(()) => Ok(()),
            Err(error) => Err(anyhow::anyhow!("{error:#}")),
        };
        Box::pin(async move { failures.record(&pool, &node_name, task, &result).await })
    }));
}

/// The events of `app.ister.events.disabled`: another implementation in the cluster takes them.
fn disabled_events(config: &Config) -> anyhow::Result<Vec<EventType>> {
    config
        .strings("app.ister.events.disabled")?
        .iter()
        .map(|name| {
            serde_json::from_value(serde_json::Value::String(name.trim().to_string()))
                .map_err(|_| anyhow::anyhow!("app.ister.events.disabled names an unknown event: {name}"))
        })
        .collect()
}

/// What this node tells the cluster about itself with every heartbeat.
fn facts(foundation: &Foundation, looked: crate::node_facts::Looked) -> impl Fn() -> Option<NodeFacts> + Send + 'static {
    let started_at = chrono::Utc::now();
    let hostname = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|name| name.trim().to_string()))
        .or_else(crate::node_facts::host_name_without_proc);
    let version = foundation.config.string_or("git.build.version", "?.?.?-development").ok();
    let ffmpeg = foundation.ffmpeg.clone();
    let pool = foundation.pool.clone();
    move || {
        let size = i32::try_from(pool.size()).unwrap_or(i32::MAX);
        let idle = i32::try_from(pool.num_idle()).unwrap_or(i32::MAX);
        Some(NodeFacts {
            hostname: hostname.clone(),
            started_at: Some(started_at),
            available_processors: std::thread::available_parallelism().map_or(1, |count| count.get() as i32),
            version: version.clone(),
            ffmpeg_major_version: Some(ffmpeg.major_version()),
            directories: Some(looked.directories()),
            helper_disks: Some(looked.helper_disks.clone()),
            offload_jobs: Some(looked.offload_jobs.clone()),
            db_pool: Some(ister_wire::messages::DbPoolFact {
                max: i32::try_from(pool.options().get_max_connections()).unwrap_or(i32::MAX),
                active: size - idle,
                idle,
                ..Default::default()
            }),
            ..Default::default()
        })
    }
}

/// The API of this node: GraphQL, REST, and who may ask what.
fn api(
    foundation: &Foundation,
    status: Arc<ClusterStatus>,
    settings: &ServerSettings,
    transcoder: Arc<ister_transcoder::TranscoderDeps>,
    disk: ister_disk::DiskDeps,
    more: Option<axum::Router>,
) -> anyhow::Result<axum::Router> {
    let config = &foundation.config;
    // A server that signs people in itself checks their tokens with the key it signed them with.
    let idp = match ister_idp::is_enabled(config)? {
        true => Some(Arc::new(ister_idp::Idp::from_config(config, foundation.pool.clone(), &settings.context_path)?)),
        false => None,
    };
    let jwt = Arc::new(match &idp {
        Some(idp) => idp.verifier(config.non_empty("app.ister.server.oidc.audience")?),
        None => JwtVerifier::from_config(config)?,
    });
    let meta = ServerMeta::from_config(config)?;
    let typesense = TypesenseProperties::from_config(config)?;
    let search =
        SearchQueryService::new(TypesenseClient::new(&typesense, Languages::from_config(config)?), typesense);
    let origins = AllowedOrigins::new(&meta.url, &config.strings("app.ister.server.websocket.allowed-origins")?);
    let library_access = Arc::new(LibraryAccess::new());
    let dead_letters = DeadLetters::new(foundation.broker.clone(), foundation.sender.clone());
    let files = ister_files::FilesDeps::with_dead_letters(disk, library_access.clone(), dead_letters.clone());
    let app = Arc::new(App {
        config: config.clone(),
        pool: foundation.pool.clone(),
        node_name: foundation.node_name.clone(),
        sender: foundation.sender.clone(),
        publisher: StatusPublisher::new(foundation.sender.clone(), foundation.node_name.clone()),
        dead_letters,
        meta,
        status,
        sharing: Arc::new(PlaybackSharing::new()),
        burn_in: BurnInSupport {
            text: foundation.ffmpeg.has_filter("subtitles"),
            bitmap: foundation.ffmpeg.has_filter("overlay"),
        },
        playback: Arc::new(ister_api::seams::Playback::from_config(config, library_access.clone())?),
        library_access: library_access.clone(),
        search,
        files: Some(files.clone()),
        transcode_state: Some({
            let transcoder = transcoder.clone();
            Arc::new(move |media_file_id| {
                let transcoder = transcoder.clone();
                Box::pin(async move {
                    let state = ister_transcoder::transcode_state(&transcoder, media_file_id).await;
                    serde_json::to_value(state).unwrap_or_default()
                })
            })
        }),
    });
    let engine = ister_api::engine(app.clone())?;
    if !engine.unresolved.is_empty() {
        tracing::warn!("{} fields of the schema have no resolver: {}", engine.unresolved.len(), engine.unresolved.join(", "));
    }
    let graphql = transport::routes(GraphqlState { schema: engine.schema, jwt: jwt.clone(), origins: Arc::new(origins) });
    let routes = graphql.merge(ister_api::rest::routes().with_state(app)).merge(ister_transcoder::routes(transcoder))
        .merge(ister_files::routes(files));
    let routes = match idp {
        Some(idp) => routes.merge(ister_idp::routes(idp)),
        None => routes,
    };
    let routes = match more {
        Some(more) => routes.merge(more),
        None => routes,
    };
    let media_access = LibraryMediaAccess { pool: foundation.pool.clone(), library_access };
    let auth = AuthState { jwt, pool: foundation.pool.clone(), media_access: Some(Arc::new(media_access)) };
    Ok(server::assemble(routes, auth, settings))
}

/// Asks for every library folder to be looked through. A server that runs alone does so at
/// each start: nobody else asks it to, and a start is also how new settings come into force,
/// so a folder that was just chosen shows what is in it without another step.
async fn scan_libraries(foundation: &Foundation) {
    let query = format!(
        "select {} from {} where directory_type = 'LIBRARY'",
        ister_db::rows::Directory::COLUMNS,
        ister_db::rows::Directory::TABLE
    );
    let directories: Vec<ister_db::rows::Directory> =
        match sqlx::query_as(ister_db::sql(query)).fetch_all(&foundation.pool).await {
            Ok(directories) => directories,
            Err(error) => {
                tracing::warn!("Could not read the library folders to look through: {error}");
                return;
            }
        };
    for directory in directories {
        let request = ister_wire::messages::NewDirectoriesScanRequestedData {
            event_type: Some(ister_wire::EventType::NewDirectoriesScanRequest),
            directory_entity_uuid: Some(directory.id),
            ..Default::default()
        };
        if let Err(error) = foundation
            .sender
            .send_scoped(ister_wire::EventType::NewDirectoriesScanRequest, &directory.name, &request)
            .await
        {
            tracing::warn!("Could not ask for {} to be looked through: {error}", directory.name);
        }
    }
}

/// Resolves when the process is asked to stop: Ctrl-C, SIGTERM, or, when `with_stdin`, the
/// end of standard input.
async fn shutdown_signal(with_stdin: bool) {
    let stdin = async {
        if !with_stdin {
            return std::future::pending().await;
        }
        use tokio::io::AsyncReadExt;
        let mut input = tokio::io::stdin();
        let mut buffer = [0u8; 256];
        // What is written to it is of no interest; that it ended is.
        while matches!(input.read(&mut buffer).await, Ok(read) if read > 0) {}
        tracing::info!("Standard input ended: what started this server is gone");
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = terminate() => {}
        () = stdin => {}
    }
}

#[cfg(unix)]
async fn terminate() {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut terminate) => {
            terminate.recv().await;
        }
        Err(error) => {
            tracing::warn!("Cannot listen for SIGTERM: {error}");
            std::future::pending().await
        }
    }
}

#[cfg(not(unix))]
async fn terminate() {
    std::future::pending().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_events_are_named_as_the_events_are() {
        let mut config = Config::with_defaults([]).unwrap();
        assert!(disabled_events(&config).unwrap().is_empty());
        config.set("app.ister.events.disabled", "MOVIE_FOUND, TRANSCODE_REQUESTED");
        assert_eq!(disabled_events(&config).unwrap(), vec![EventType::MovieFound, EventType::TranscodeRequested]);
        config.set("app.ister.events.disabled", "NO_SUCH_EVENT");
        assert!(disabled_events(&config).is_err());
    }
}
