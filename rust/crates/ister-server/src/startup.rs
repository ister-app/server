//! What a node writes down about itself when it starts: its own row, the libraries and
//! directories of its configuration, and its cache directories.

use anyhow::{Context, bail};
use ister_config::Config;
use ister_core::queues::DirectoryQueueNames;
use ister_db::rows::{Directory, Library, Node};
use ister_storage::config::{DirectoryEntry, OwnDirectoriesProperties, S3Connection, S3Properties, SharedStorageProperties};
use ister_storage::object_store::ObjectRef;
use ister_storage::{ThisNode, directories};
use sqlx::PgPool;
use uuid::Uuid;

/// A library of the configuration (`app.ister.disk.libraries[n]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryEntry {
    pub name: String,
    /// The name of a library type, as configured.
    pub library_type: String,
}

pub struct StartupTasks {
    pub pool: PgPool,
    pub node: ThisNode,
    pub libraries: Vec<LibraryEntry>,
    pub directories: Vec<DirectoryEntry>,
    pub queue_names: DirectoryQueueNames,
    pub s3: S3Properties,
    pub shared_storage: SharedStorageProperties,
    pub cache_dir: String,
}

impl StartupTasks {
    pub fn from_config(config: &Config, pool: PgPool) -> anyhow::Result<Self> {
        let libraries = config
            .list("app.ister.disk.libraries")
            .iter()
            .map(|entry| Ok(LibraryEntry { name: entry.string("name")?, library_type: entry.string("type")? }))
            .collect::<Result<Vec<_>, ister_config::ConfigError>>()?;
        Ok(Self {
            pool,
            node: ThisNode::from_config(config)?,
            libraries,
            directories: OwnDirectoriesProperties::from_config(config)?.directories,
            queue_names: DirectoryQueueNames::from_config(config)?,
            s3: S3Properties::from_config(config)?,
            shared_storage: SharedStorageProperties::from_config(config)?,
            // As it is stored and compared from here on, however it was typed.
            cache_dir: ister_storage::path_strings::portable(&config.string("app.ister.server.cache-dir")?).into_owned(),
        })
    }

    /// Creates what is not there yet and refuses what contradicts the cluster. An error means
    /// the node must not start.
    pub async fn run(&self) -> anyhow::Result<Node> {
        let node =
            ister_domain::nodes::update_or_create(&self.pool, &self.node.name, &self.node.url, &self.node.version).await?;
        for library in &self.libraries {
            self.library(library).await?;
        }
        for directory in &self.directories {
            if is_s3(directory) {
                self.s3_directory(directory, &node).await?;
            } else {
                self.local_directory(directory, &node).await?;
            }
        }
        self.cache_directory(&node).await?;
        self.shared_cache_directory(&node).await?;
        self.check_helper_disks(&node).await?;
        Ok(node)
    }

    async fn library(&self, library: &LibraryEntry) -> anyhow::Result<()> {
        // Several nodes start with the same libraries; whoever is second finds it there.
        sqlx::query(
            "insert into library_entity (id, date_created, date_updated, library_type, name)
             values ($1, now(), now(), $2, $3) on conflict (name) do nothing",
        )
        .bind(Uuid::new_v4())
        .bind(library.library_type.trim().to_ascii_uppercase())
        .bind(&library.name)
        .execute(&self.pool)
        .await
        .with_context(|| format!("library {}", library.name))?;
        Ok(())
    }

    async fn library_named(&self, name: Option<&str>, directory: &str) -> anyhow::Result<Library> {
        let name = name.unwrap_or_default();
        let query = format!("select {} from {} where name = $1", Library::COLUMNS, Library::TABLE);
        sqlx::query_as(ister_db::sql(query))
            .bind(name)
            .fetch_optional(&self.pool)
            .await?
            .with_context(|| format!("Directory {directory} refers to library '{name}', which does not exist"))
    }

    async fn local_directory(&self, config: &DirectoryEntry, node: &Node) -> anyhow::Result<()> {
        let name = config.name.as_deref().context("a directory without a name")?;
        let path = config.path.clone().unwrap_or_default();
        match directories::find_by_name(&self.pool, name).await? {
            Some(directory) => {
                if directories::is_s3(&directory) {
                    bail!(
                        "Directory {name} is an S3 directory ({}) in the cluster but configured with a local path here",
                        directory.path
                    );
                }
                if directory.node_entity_id != Some(node.id) {
                    bail!("Directory {name} name is already used by an other node");
                }
                if directory.path != path {
                    sqlx::query("update directory_entity set path = $2, date_updated = now() where id = $1")
                        .bind(directory.id)
                        .bind(&path)
                        .execute(&self.pool)
                        .await?;
                }
                self.attach(&directory, node).await
            }
            None => {
                let library = self.library_named(config.library.as_deref(), name).await?;
                let created = NewDirectory {
                    name,
                    owner: Some(node.id),
                    library: Some(library.id),
                    path: &path,
                    directory_type: directories::TYPE_LIBRARY,
                    s3: None,
                };
                if !self.create(&created, node).await? {
                    bail!("Directory {name} name is already used by an other node");
                }
                Ok(())
            }
        }
    }

    /// An S3 directory has no owner: the first node to start creates it, every node that lists
    /// it with the same connection, bucket and prefix attaches to it (and so consumes its
    /// queues), and a node whose configuration points the same name at another bucket or
    /// prefix refuses to start: two nodes scanning different prefixes into one directory
    /// would delete each other's rows.
    async fn s3_directory(&self, config: &DirectoryEntry, node: &Node) -> anyhow::Result<()> {
        let name = config.name.as_deref().context("a directory without a name")?;
        if config.path.as_deref().is_some_and(|path| !path.trim().is_empty()) {
            bail!("Directory {name} has both path and s3-connection; an S3 directory takes only s3-connection + prefix");
        }
        let connection_name = config.s3_connection.as_deref().unwrap_or_default();
        let connection = self.s3.connection(connection_name).with_context(|| {
            format!(
                "Directory {name} refers to S3 connection '{connection_name}' which is not configured \
                 (app.ister.s3.connections)"
            )
        })?;
        let target = S3Target::of(connection, config.prefix.as_deref());
        let mut existing = directories::find_by_name(&self.pool, name).await?;
        if existing.is_none() {
            let library = self.library_named(config.library.as_deref(), name).await?;
            let created = NewDirectory {
                name,
                owner: None,
                library: Some(library.id),
                path: &target.uri,
                directory_type: directories::TYPE_LIBRARY,
                s3: Some(&target),
            };
            if self.create(&created, node).await? {
                tracing::info!("Created S3 directory {name} at {}", target.uri);
                return Ok(());
            }
            // Another node created it in the meantime: attach to that one.
            existing = directories::find_by_name(&self.pool, name).await?;
        }
        let directory = existing.with_context(|| format!("directory {name} disappeared while starting"))?;
        if !directories::is_s3(&directory) {
            let owner = match directory.node_entity_id {
                Some(id) => ister_domain::nodes::find_by_id(&self.pool, id).await?.map(|owner| owner.name),
                None => None,
            };
            bail!(
                "Directory {name} is a local directory of node {} but configured as S3 here",
                owner.unwrap_or_default()
            );
        }
        if directory.path != target.uri || directory.s3_connection.as_deref() != Some(target.connection.as_str()) {
            bail!(
                "Directory {name} is {} (connection {}) in the cluster, but this node configured {} (connection {})",
                directory.path,
                directory.s3_connection.as_deref().unwrap_or("null"),
                target.uri,
                target.connection
            );
        }
        self.attach(&directory, node).await
    }

    /// The node's own cache directory.
    async fn cache_directory(&self, node: &Node) -> anyhow::Result<()> {
        let existing = directories::find_by_type_and_node(&self.pool, directories::TYPE_CACHE, node.id).await?;
        match existing.first() {
            Some(cache) => self.attach(cache, node).await,
            None => {
                let name = format!("{}-cache-directory", node.name);
                let created = NewDirectory {
                    name: &name,
                    owner: Some(node.id),
                    library: None,
                    path: &self.cache_dir,
                    directory_type: directories::TYPE_CACHE,
                    s3: None,
                };
                if !self.create(&created, node).await? {
                    bail!("Directory {name} name is already used by an other node");
                }
                Ok(())
            }
        }
    }

    /// The cluster-shared S3 cache (`app.ister.server.cache-s3-connection`): one CACHE
    /// directory named `<cluster>-s3-cache`, created by the first node and attached to by every
    /// node that configures it. The node's own cache directory stays: its rows are still
    /// served from there, only new derived files go to the shared one.
    async fn shared_cache_directory(&self, node: &Node) -> anyhow::Result<()> {
        if !self.shared_storage.is_shared_cache() {
            return Ok(());
        }
        let connection_name = self.shared_storage.cache_s3_connection.as_deref().unwrap_or_default();
        let connection = self.s3.connection(connection_name).with_context(|| {
            format!(
                "app.ister.server.cache-s3-connection refers to S3 connection '{connection_name}' which is not \
                 configured (app.ister.s3.connections)"
            )
        })?;
        let target = S3Target::of(connection, Some(&self.shared_storage.cache_s3_prefix));
        let name = self.queue_names.cache_dir_name();
        let mut existing = directories::find_by_name(&self.pool, &name).await?;
        if existing.is_none() {
            let created = NewDirectory {
                name: &name,
                owner: None,
                library: None,
                path: &target.uri,
                directory_type: directories::TYPE_CACHE,
                s3: Some(&target),
            };
            if self.create(&created, node).await? {
                tracing::info!("Created shared S3 cache directory {name} at {}", target.uri);
                return Ok(());
            }
            existing = directories::find_by_name(&self.pool, &name).await?;
        }
        let directory = existing.with_context(|| format!("directory {name} disappeared while starting"))?;
        if !directories::is_s3(&directory)
            || directory.path != target.uri
            || directory.s3_connection.as_deref() != Some(target.connection.as_str())
        {
            bail!(
                "Shared cache directory {name} is {} (connection {}) in the cluster, but this node configured {} \
                 (connection {})",
                directory.path,
                directory.s3_connection.as_deref().unwrap_or("null"),
                target.uri,
                target.connection
            );
        }
        self.attach(&directory, node).await
    }

    /// Helper disk names are used verbatim as queue suffixes, so a typo silently gives a queue
    /// nobody publishes to. A warning, not a failure: in a cluster start the helper may come up
    /// before the owning node has registered its directories.
    async fn check_helper_disks(&self, node: &Node) -> anyhow::Result<Vec<String>> {
        let mut warnings = Vec::new();
        for name in self.queue_names.all_helper_directory_names() {
            let warning = match directories::find_by_name(&self.pool, &name).await? {
                None => Some(format!(
                    "Helper disk '{name}' is not a known directory in the cluster (typo, or the owning node has not \
                     started yet)"
                )),
                Some(directory) if directories::is_s3(&directory) => Some(format!(
                    "Helper disk '{name}' is an S3 directory; attach to it with app.ister.disk.directories instead of \
                     app.ister.helper.disks"
                )),
                Some(directory) if directory.node_entity_id == Some(node.id) => Some(format!(
                    "Helper disk '{name}' is owned by this node itself; listing it under app.ister.helper.disks has no \
                     effect"
                )),
                Some(_) => None,
            };
            if let Some(warning) = warning {
                tracing::warn!("{warning}");
                warnings.push(warning);
            }
        }
        Ok(warnings)
    }

    /// `false` when a directory of that name was created by somebody else just now.
    async fn create(&self, directory: &NewDirectory<'_>, node: &Node) -> anyhow::Result<bool> {
        let id = Uuid::new_v4();
        let mut transaction = self.pool.begin().await?;
        let inserted = sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, node_entity_id, library_entity_id, name,
                                           path, directory_type, storage_kind, s3_connection, s3_bucket, s3_prefix)
             values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $8, $9, $10) on conflict (name) do nothing",
        )
        .bind(id)
        .bind(directory.owner)
        .bind(directory.library)
        .bind(directory.name)
        .bind(directory.path)
        .bind(directory.directory_type)
        .bind(if directory.s3.is_some() { directories::STORAGE_S3 } else { directories::STORAGE_LOCAL })
        .bind(directory.s3.map(|target| target.connection.as_str()))
        .bind(directory.s3.map(|target| target.bucket.as_str()))
        .bind(directory.s3.map(|target| target.prefix.as_str()))
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if inserted == 0 {
            return Ok(false);
        }
        sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
            .bind(id)
            .bind(node.id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }

    async fn attach(&self, directory: &Directory, node: &Node) -> anyhow::Result<()> {
        let attached = sqlx::query(
            "insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2) on conflict do nothing",
        )
        .bind(directory.id)
        .bind(node.id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if attached > 0 {
            tracing::info!("Node {} attached to directory {}", node.name, directory.name);
        }
        Ok(())
    }
}

fn is_s3(directory: &DirectoryEntry) -> bool {
    directory.s3_connection.as_deref().is_some_and(|name| !name.trim().is_empty())
}

struct NewDirectory<'a> {
    name: &'a str,
    owner: Option<Uuid>,
    library: Option<Uuid>,
    path: &'a str,
    directory_type: &'a str,
    s3: Option<&'a S3Target>,
}

struct S3Target {
    connection: String,
    bucket: String,
    prefix: String,
    uri: String,
}

impl S3Target {
    fn of(connection: &S3Connection, prefix: Option<&str>) -> Self {
        let bucket = connection.bucket.clone().unwrap_or_default();
        let prefix = normalize_prefix(prefix);
        let uri = ObjectRef::new(&bucket, &prefix).uri();
        Self { connection: connection.name.clone().unwrap_or_default(), bucket, prefix, uri }
    }
}

/// A key prefix without the slashes and whitespace around it; nothing is the bucket's root.
pub fn normalize_prefix(prefix: Option<&str>) -> String {
    prefix.unwrap_or_default().trim().trim_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_db::testing::TestDb;

    fn tasks(db: &TestDb, node: &str, settings: &[(&str, &str)]) -> StartupTasks {
        let mut config = Config::with_defaults([]).unwrap();
        config.set("app.ister.server.name", node);
        config.set("app.ister.server.url", format!("http://{node}:8080"));
        config.set("app.ister.server.cache-dir", "/cache");
        for (key, value) in settings {
            config.set(key, *value);
        }
        StartupTasks::from_config(&config, db.pool.clone()).unwrap()
    }

    const SHOWS: &[(&str, &str)] = &[
        ("app.ister.disk.libraries[0].name", "shows"),
        ("app.ister.disk.libraries[0].type", "SHOW"),
        ("app.ister.disk.directories[0].name", "disk1"),
        ("app.ister.disk.directories[0].path", "/disk1"),
        ("app.ister.disk.directories[0].library", "shows"),
    ];

    const S3: &[(&str, &str)] = &[
        ("app.ister.disk.libraries[0].name", "shows"),
        ("app.ister.disk.libraries[0].type", "SHOW"),
        ("app.ister.s3.connections[0].name", "garage"),
        ("app.ister.s3.connections[0].bucket", "media"),
        ("app.ister.s3.connections[0].endpoint", "http://garage:3900"),
        ("app.ister.disk.directories[0].name", "shows-s3"),
        ("app.ister.disk.directories[0].s3-connection", "garage"),
        ("app.ister.disk.directories[0].prefix", "/media/shows/"),
        ("app.ister.disk.directories[0].library", "shows"),
    ];

    fn with<'a>(base: &[(&'a str, &'a str)], more: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
        base.iter().chain(more).copied().collect()
    }

    async fn attached(db: &TestDb, directory: &str) -> Vec<String> {
        sqlx::query_scalar(
            "select n.name from directory_node dn join node_entity n on n.id = dn.node_entity_id
             join directory_entity d on d.id = dn.directory_entity_id where d.name = $1 order by n.name",
        )
        .bind(directory)
        .fetch_all(&db.pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_first_start_registers_the_node_its_libraries_directories_and_cache() {
        let Some(db) = TestDb::create().await else { return };
        let node = tasks(&db, "a", SHOWS).run().await.unwrap();
        assert_eq!((node.name.as_str(), node.url.as_str()), ("a", "http://a:8080"));

        let disk = directories::find_by_name(&db.pool, "disk1").await.unwrap().unwrap();
        assert_eq!((disk.path.as_str(), disk.directory_type.as_str(), disk.storage_kind.as_str()), ("/disk1", "LIBRARY", "LOCAL"));
        assert_eq!(disk.node_entity_id, Some(node.id));
        assert!(disk.library_entity_id.is_some());
        let cache = directories::find_by_name(&db.pool, "a-cache-directory").await.unwrap().unwrap();
        assert_eq!((cache.path.as_str(), cache.directory_type.as_str()), ("/cache", "CACHE"));
        assert_eq!(attached(&db, "disk1").await, ["a"]);
        assert_eq!(attached(&db, "a-cache-directory").await, ["a"]);

        // A second start changes nothing, a moved directory gets its new path.
        tasks(&db, "a", SHOWS).run().await.unwrap();
        tasks(&db, "a", &with(SHOWS, &[("app.ister.disk.directories[0].path", "/moved")])).run().await.unwrap();
        let moved = directories::find_by_name(&db.pool, "disk1").await.unwrap().unwrap();
        assert_eq!((moved.id, moved.path.as_str()), (disk.id, "/moved"));
        let counts: (i64, i64, i64) = sqlx::query_as(
            "select (select count(*) from library_entity), (select count(*) from directory_entity), (select count(*) from node_entity)",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(counts, (1, 2, 1));
        db.close().await;
    }

    #[tokio::test]
    async fn a_directory_name_of_another_node_and_an_unknown_library_refuse_to_start() {
        let Some(db) = TestDb::create().await else { return };
        tasks(&db, "a", SHOWS).run().await.unwrap();
        let error = tasks(&db, "b", SHOWS).run().await.unwrap_err().to_string();
        assert_eq!(error, "Directory disk1 name is already used by an other node");

        let unknown = with(SHOWS, &[("app.ister.disk.directories[0].name", "disk9"), ("app.ister.disk.directories[0].library", "films")]);
        let error = tasks(&db, "a", &unknown).run().await.unwrap_err().to_string();
        assert!(error.contains("library 'films'"), "{error}");
        db.close().await;
    }

    #[tokio::test]
    async fn an_s3_directory_has_no_owner_and_every_node_that_lists_it_attaches() {
        let Some(db) = TestDb::create().await else { return };
        tasks(&db, "a", S3).run().await.unwrap();
        tasks(&db, "b", S3).run().await.unwrap();
        let directory = directories::find_by_name(&db.pool, "shows-s3").await.unwrap().unwrap();
        assert_eq!(directory.node_entity_id, None);
        assert_eq!(directory.path, "s3://media/media/shows");
        assert_eq!(
            (directory.storage_kind.as_str(), directory.s3_connection.as_deref(), directory.s3_bucket.as_deref(), directory.s3_prefix.as_deref()),
            ("S3", Some("garage"), Some("media"), Some("media/shows"))
        );
        assert_eq!(attached(&db, "shows-s3").await, ["a", "b"]);

        let elsewhere = with(S3, &[("app.ister.disk.directories[0].prefix", "other")]);
        let error = tasks(&db, "c", &elsewhere).run().await.unwrap_err().to_string();
        assert_eq!(
            error,
            "Directory shows-s3 is s3://media/media/shows (connection garage) in the cluster, but this node configured \
             s3://media/other (connection garage)"
        );
        db.close().await;
    }

    #[tokio::test]
    async fn contradicting_s3_configuration_refuses_to_start() {
        let Some(db) = TestDb::create().await else { return };
        let both = with(S3, &[("app.ister.disk.directories[0].path", "/disk")]);
        assert!(tasks(&db, "a", &both).run().await.unwrap_err().to_string().contains("has both path and s3-connection"));

        let unknown = with(S3, &[("app.ister.disk.directories[0].s3-connection", "nowhere")]);
        let error = tasks(&db, "a", &unknown).run().await.unwrap_err().to_string();
        assert!(error.contains("S3 connection 'nowhere' which is not configured"), "{error}");

        tasks(&db, "a", S3).run().await.unwrap();
        let local = [
            ("app.ister.disk.directories[0].name", "shows-s3"),
            ("app.ister.disk.directories[0].path", "/disk"),
            ("app.ister.disk.directories[0].library", "shows"),
        ];
        let error = tasks(&db, "b", &local).run().await.unwrap_err().to_string();
        assert!(error.starts_with("Directory shows-s3 is an S3 directory (s3://media/media/shows) in the cluster"), "{error}");

        tasks(&db, "c", SHOWS).run().await.unwrap();
        let as_s3 = with(S3, &[("app.ister.disk.directories[0].name", "disk1")]);
        let error = tasks(&db, "d", &as_s3).run().await.unwrap_err().to_string();
        assert_eq!(error, "Directory disk1 is a local directory of node c but configured as S3 here");
        db.close().await;
    }

    #[tokio::test]
    async fn the_shared_cache_is_one_directory_for_the_cluster() {
        let Some(db) = TestDb::create().await else { return };
        let shared = with(S3, &[("app.ister.server.cache-s3-connection", "garage"), ("app.ister.cluster.name", "home")]);
        tasks(&db, "a", &shared).run().await.unwrap();
        tasks(&db, "b", &shared).run().await.unwrap();
        let cache = directories::find_by_name(&db.pool, "home-s3-cache").await.unwrap().unwrap();
        assert_eq!((cache.path.as_str(), cache.directory_type.as_str(), cache.node_entity_id), ("s3://media/cache", "CACHE", None));
        assert_eq!(attached(&db, "home-s3-cache").await, ["a", "b"]);
        // Each node keeps a cache directory of its own next to it.
        assert!(directories::find_by_name(&db.pool, "b-cache-directory").await.unwrap().is_some());

        let other = with(&shared, &[("app.ister.server.cache-s3-prefix", "elsewhere")]);
        let error = tasks(&db, "c", &other).run().await.unwrap_err().to_string();
        assert!(error.starts_with("Shared cache directory home-s3-cache is s3://media/cache"), "{error}");
        db.close().await;
    }

    #[tokio::test]
    async fn a_helper_disk_that_makes_no_sense_is_warned_about_and_does_not_stop_the_start() {
        let Some(db) = TestDb::create().await else { return };
        tasks(&db, "a", SHOWS).run().await.unwrap();
        let helper = [
            ("app.ister.helper.disks[0].name", "disk1"),
            ("app.ister.helper.disks[1].name", "typo"),
        ];
        let b = tasks(&db, "b", &helper);
        let node = b.run().await.unwrap();
        let warnings = b.check_helper_disks(&node).await.unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("Helper disk 'typo' is not a known directory"));

        let own = with(SHOWS, &[("app.ister.helper.disks[0].name", "disk1")]);
        let a = tasks(&db, "a", &own);
        let node = a.run().await.unwrap();
        assert!(a.check_helper_disks(&node).await.unwrap()[0].contains("owned by this node itself"));
        db.close().await;
    }

    #[test]
    fn prefixes_lose_their_slashes_and_whitespace() {
        assert_eq!(normalize_prefix(None), "");
        assert_eq!(normalize_prefix(Some("  /media/shows// ")), "media/shows");
        assert_eq!(normalize_prefix(Some("/")), "");
    }
}
