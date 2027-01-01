//! Enriches a new or changed game from what its files say.
//!
//! A PS3 game's title, title id and icon come out of `PARAM.SFO` and `ICON0.PNG`; PC and Steam
//! games get their save locations from the Ludusavi manifest; a Steam game without artwork
//! gets its cover and background from Steam's CDN. Local facts win: a cover scanned from the
//! game folder is never replaced, and an administrator's save paths are kept next to the
//! manifest's.
//!
//! Files and providers are read before anything is written, the changed columns are written
//! in one statement, and the Steam downloads only start once that is committed: a slow CDN
//! then delays the artwork, never the title and the save paths.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::activity;
use ister_core::messaging::Handler;
use ister_db::rows::{Directory, Game};
use ister_domain::enums::GameForm;
use ister_wire::EventType;
use ister_wire::enums::{ImageType, SearchEntityType};
use ister_wire::messages::GameFoundData;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::ImageOwner;
use crate::game::param_sfo::ParamSfo;
use crate::game::steam::{DOWNLOAD_TIMEOUT, artwork_present};
use crate::game::{ludusavi, save_paths};
use crate::images::NewImage;
use crate::outbox::Events;
use crate::store;

const MAX_SFO_BYTES: u64 = 1 << 20;
const MAX_ICON_BYTES: u64 = 4 << 20;

/// The folder of a PS3 game that holds `PARAM.SFO` and `ICON0.PNG`.
const PS3_MARKER: &str = "PS3_GAME/";

pub struct GameFoundHandler {
    deps: Arc<WorkerDeps>,
}

impl GameFoundHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    pub async fn run(&self, message: &GameFoundData) -> Result<Events, HandlerError> {
        let mut events = Events::new();
        let game_id = message.game_id.ok_or_else(|| HandlerError::permanent("game found without a game id"))?;
        let (game, directory) = {
            let mut conn = self.deps.pool.acquire().await?;
            let Some(game) = store::find::<Game>(&mut conn, Game::TABLE, Game::COLUMNS, game_id).await? else {
                return Ok(events);
            };
            let directory = match game.directory_entity_id {
                Some(id) => store::find::<Directory>(&mut conn, Directory::TABLE, Directory::COLUMNS, id).await?,
                None => None,
            };
            (game, directory)
        };
        activity::subject(display_title(&game).to_string());
        let form = GameForm::parse(&game.form);

        if form == Some(GameForm::Ps3Folder)
            && let Some(directory) = &directory
            && !self.deps.own_directories().contains(&directory.name)
        {
            // The shared queue gives the event to any node; the files are on one.
            events.outbox.push_scoped(EventType::GameFound, &directory.name, message);
            return Ok(events);
        }

        let mut enriched = game.clone();
        if form == Some(GameForm::Ps3Folder) {
            self.read_param_sfo(&mut enriched, directory.as_ref()).await;
            self.save_icon_if_no_artwork(&mut events, &game, directory.as_ref()).await?;
        }
        if form.is_some_and(uses_ludusavi) {
            self.resolve_save_paths(&mut enriched).await;
        }
        // Whether the game is one to fetch Steam artwork for is decided before its images are
        // asked for; most games are not.
        let downloads = match self.deps.steam.candidate(game.steam_app_id) {
            Some(app_id) => self.deps.steam.plan(Some(app_id), self.image_types(game_id).await?),
            None => Vec::new(),
        };

        if enriched != game {
            self.save(&enriched).await?;
            events.search_index(SearchEntityType::Game, game_id);
        }

        for download in &downloads {
            let image = NewImage {
                url: &download.url,
                image_type: download.image_type,
                language: download.language.as_deref(),
                source_uri: Some(&download.source_uri),
                owner: ImageOwner::Game(game_id),
                timeout: Some(DOWNLOAD_TIMEOUT),
            };
            // Not every app has every asset (tools, very old or delisted games), and the
            // artwork is only nice to have: the backfill of missing artwork tries again.
            if let Err(error) = self.deps.images.download_and_save(&mut events, &image).await {
                let app_id = game.steam_app_id.unwrap_or_default();
                tracing::info!("No Steam {:?} for {} ({app_id}): {error}", download.image_type, game.name);
            }
        }
        Ok(events)
    }

    /// TITLE and TITLE_ID from PARAM.SFO; the folder name stays the identity, the title the display.
    async fn read_param_sfo(&self, game: &mut Game, directory: Option<&Directory>) {
        let (Some(directory), Some(path)) = (directory, ps3_file(game, "PARAM.SFO")) else {
            return;
        };
        let entries = match self.read(directory, &path, MAX_SFO_BYTES).await {
            Ok(bytes) => ParamSfo::parse(&bytes).map_err(anyhow::Error::from),
            Err(error) => Err(error),
        };
        let entries = match entries {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!("Unreadable PARAM.SFO for {}: {error}", game.name);
                return;
            }
        };
        if let Some(title) = entries.title() {
            game.title = Some(title);
        }
        if let Some(title_id) = entries.string("TITLE_ID") {
            game.title_id = Some(title_id.to_string());
        }
    }

    /// ICON0.PNG becomes the cover when the game has no artwork of its own.
    async fn save_icon_if_no_artwork(
        &self,
        events: &mut Events,
        game: &Game,
        directory: Option<&Directory>,
    ) -> Result<(), HandlerError> {
        if artwork_present(self.image_types(game.id).await?) {
            return Ok(());
        }
        let (Some(directory), Some(path)) = (directory, ps3_file(game, "ICON0.PNG")) else {
            return Ok(());
        };
        if !self.deps.file_access.exists(directory, &path).await.unwrap_or(false) {
            return Ok(());
        }
        let png = match self.read(directory, &path, MAX_ICON_BYTES).await {
            Ok(png) => png,
            Err(error) => {
                tracing::warn!("Could not copy ICON0.PNG for {}: {error}", game.name);
                return Ok(());
            }
        };
        let source_uri = format!("ps3sfo://{}/ICON0.PNG", game.id);
        let image = NewImage {
            url: "",
            image_type: ImageType::Cover,
            language: None,
            source_uri: Some(&source_uri),
            owner: ImageOwner::Game(game.id),
            timeout: None,
        };
        let key = format!("games/{}/{}.png", game.id, Uuid::new_v4());
        match self.deps.images.save_bytes(events, &key, png, "image/png", &image).await {
            Err(error) if error.is_about_this_image() => {
                tracing::warn!("Could not copy ICON0.PNG for {}: {error}", game.name);
                Ok(())
            }
            other => Ok(other?),
        }
    }

    /// The first `limit` bytes of a file of the game.
    async fn read(&self, directory: &Directory, path: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
        let body = self.deps.file_access.open(directory, path).await?;
        let mut bytes = Vec::new();
        body.take(limit).read_to_end(&mut bytes).await?;
        Ok(bytes)
    }

    /// The save locations the manifest knows for the game, by Steam app id or by title.
    async fn resolve_save_paths(&self, game: &mut Game) {
        let mut found = self.deps.ludusavi.find(game.steam_app_id, Some(display_title(game))).await;
        if found.matched_by == ludusavi::MatchedBy::None && game.title.is_some() {
            // The folder name may be the cleaner title.
            found = self.deps.ludusavi.find(None, Some(&game.name)).await;
        }
        game.manifest_save_paths = found.entry.as_ref().map(|entry| save_paths::to_json(&entry.save_paths));
        game.steam_cloud = found.entry.as_ref().is_some_and(|entry| entry.steam_cloud);
        game.manifest_matched_by = Some(found.matched_by.as_str().to_string());
    }

    /// The types of the images the game has.
    async fn image_types(&self, game_id: Uuid) -> sqlx::Result<Vec<Option<ImageType>>> {
        let types: Vec<String> = sqlx::query_scalar("select type from image_entity where game_entity_id = $1")
            .bind(game_id)
            .fetch_all(&self.deps.pool)
            .await?;
        Ok(types.iter().map(|name| image_type(name)).collect())
    }

    async fn save(&self, game: &Game) -> sqlx::Result<()> {
        sqlx::query(
            "update game_entity
             set title = $2, title_id = $3, manifest_save_paths = $4, steam_cloud = $5, manifest_matched_by = $6,
                 date_updated = $7
             where id = $1",
        )
        .bind(game.id)
        .bind(&game.title)
        .bind(&game.title_id)
        .bind(&game.manifest_save_paths)
        .bind(game.steam_cloud)
        .bind(&game.manifest_matched_by)
        .bind(Utc::now())
        .execute(&self.deps.pool)
        .await?;
        Ok(())
    }
}

/// The title to show: the one the files or the store gave when known, else the folder name.
fn display_title(game: &Game) -> &str {
    match game.title.as_deref() {
        Some(title) if !title.trim().is_empty() => title,
        _ => &game.name,
    }
}

fn uses_ludusavi(form: GameForm) -> bool {
    matches!(form, GameForm::Steam | GameForm::PcPortableZip | GameForm::PcLinuxInstaller | GameForm::PcLinuxPortable)
}

fn image_type(name: &str) -> Option<ImageType> {
    match name {
        "COVER" => Some(ImageType::Cover),
        "BACKGROUND" => Some(ImageType::Background),
        "ICON" => Some(ImageType::Icon),
        _ => Some(ImageType::Unknown),
    }
}

/// `<root>/[wrapper/]PS3_GAME/<name>`, from the entry path the scan recorded.
fn ps3_file(game: &Game, name: &str) -> Option<String> {
    let (root, entry) = (game.root_path.as_deref()?, game.entry_path.as_deref()?);
    let marker = entry.find(PS3_MARKER)?;
    Some(format!("{root}/{}{PS3_MARKER}{name}", &entry[..marker]))
}

#[async_trait]
impl Handler for GameFoundHandler {
    type Message = GameFoundData;

    fn handles(&self) -> EventType {
        EventType::GameFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let events = self.run(&message).await?;
        events.publish(&self.deps.sender).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::save_paths::SavePath;
    use crate::testing::{V, World};
    use ister_wire::messages::{ImageFoundData, SearchIndexRequestedData};
    use std::path::PathBuf;
    use std::sync::Mutex;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const MANIFEST: &str = "\
Stardew Valley:
  files:
    <winAppData>/StardewValley/Saves:
      tags: [save]
      when:
        - os: windows
  steam:
    id: 413150
  cloud:
    steam: true
Celeste:
  files:
    <base>/Saves:
      tags: [save]
  steam:
    id: 504230
";

    enum Value<'a> {
        Text(&'a str),
        Number(u32),
    }
    use Value::{Number, Text};

    /// A PSF file the way the PS3 SDK lays it out: header, index, key table, data table.
    fn sfo(values: &[(&str, Value)]) -> Vec<u8> {
        let (mut keys, mut data, mut index) = (Vec::new(), Vec::new(), Vec::new());
        for (key, value) in values {
            let key_offset = keys.len() as u16;
            keys.extend_from_slice(key.as_bytes());
            keys.push(0);
            let data_offset = data.len() as u32;
            let (format, length): (u16, u32) = match value {
                Number(number) => {
                    data.extend_from_slice(&number.to_le_bytes());
                    (0x0404, 4)
                }
                Text(text) => {
                    data.extend_from_slice(text.as_bytes());
                    data.push(0);
                    (0x0204, text.len() as u32 + 1)
                }
            };
            while data.len() % 4 != 0 {
                data.push(0);
            }
            index.extend_from_slice(&key_offset.to_le_bytes());
            index.extend_from_slice(&format.to_le_bytes());
            index.extend_from_slice(&length.to_le_bytes());
            index.extend_from_slice(&length.to_le_bytes());
            index.extend_from_slice(&data_offset.to_le_bytes());
        }
        let key_table_start = 0x14 + index.len() as u32;
        let data_table_start = key_table_start + keys.len() as u32;
        let mut out = vec![0, b'P', b'S', b'F'];
        out.extend_from_slice(&0x0101u32.to_le_bytes());
        out.extend_from_slice(&key_table_start.to_le_bytes());
        out.extend_from_slice(&data_table_start.to_le_bytes());
        out.extend_from_slice(&(values.len() as u32).to_le_bytes());
        out.extend_from_slice(&index);
        out.extend_from_slice(&keys);
        out.extend_from_slice(&data);
        out
    }

    struct Fixture {
        world: World,
        library: Uuid,
        /// The library directory `games-1`, a folder under the world's temp directory.
        directory: Uuid,
        games: PathBuf,
    }

    impl Fixture {
        /// This node serves `games-1`; no manifest and no Steam CDN can be reached.
        async fn create() -> Option<Self> {
            Self::with(&[]).await
        }

        async fn with(settings: &[(&str, &str)]) -> Option<Self> {
            let mut all = vec![("app.ister.disk.directories[0].name", "games-1")];
            all.extend_from_slice(settings);
            let world = World::with(&all).await?;
            let library = world.library("GAME").await;
            let games = world.tmp.path().join("games");
            let directory = world.directory_on("games-1", Some(library), world.node_id).await;
            let path = games.to_string_lossy().into_owned();
            world.update("directory_entity", directory, &[("path", V::from(path))]).await;
            Some(Self { world, library, directory, games })
        }

        fn root(&self) -> PathBuf {
            self.games.join("ps3/Demon's Souls (2009)")
        }

        async fn ps3_game(&self, entry_path: &str, more: &[(&str, V)]) -> Uuid {
            let mut columns = vec![
                ("library_entity_id", V::from(self.library)),
                ("platform", V::from("PS3")),
                ("form", V::from("PS3_FOLDER")),
                ("name", V::from("Demon's Souls")),
                ("path_year", V::from(2009)),
                ("directory_entity_id", V::from(self.directory)),
                ("root_path", V::from(self.root().to_string_lossy().into_owned())),
                ("entry_path", V::from(entry_path)),
            ];
            columns.extend(more.iter().cloned());
            // A later column of the same name replaces the earlier one.
            let mut unique: Vec<(&str, V)> = Vec::new();
            for (name, value) in columns {
                unique.retain(|(existing, _)| *existing != name);
                unique.push((name, value));
            }
            self.world.insert("game_entity", &unique).await
        }

        async fn pc_game(&self, form: &str, name: &str, more: &[(&str, V)]) -> Uuid {
            let mut columns = vec![
                ("library_entity_id", V::from(self.library)),
                ("platform", V::from(if form == "ROM" { "SNES" } else { "PC" })),
                ("form", V::from(form)),
                ("name", V::from(name)),
            ];
            columns.extend(more.iter().cloned());
            self.world.insert("game_entity", &columns).await
        }

        async fn write(&self, relative: &str, bytes: &[u8]) {
            let file = self.root().join(relative);
            tokio::fs::create_dir_all(file.parent().unwrap()).await.unwrap();
            tokio::fs::write(file, bytes).await.unwrap();
        }

        async fn game(&self, id: Uuid) -> Game {
            self.world.row(Game::TABLE, Game::COLUMNS, id).await
        }

        async fn handle(&self, id: Uuid) -> Events {
            GameFoundHandler::new(self.world.deps.clone()).run(&event(id)).await.unwrap()
        }

        async fn close(self) {
            self.world.close().await;
        }
    }

    fn event(game_id: Uuid) -> GameFoundData {
        GameFoundData { event_type: Some(EventType::GameFound), game_id: Some(game_id), ..Default::default() }
    }

    fn indexed(events: &Events) -> Vec<Option<Uuid>> {
        events.sent::<SearchIndexRequestedData>().into_iter().map(|(_, data)| data.entity_id).collect()
    }

    async fn manifest_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/manifest.yaml"))
            .respond_with(ResponseTemplate::new(200).set_body_string(MANIFEST))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn handles_game_found() {
        let Some(world) = World::create().await else { return };
        assert_eq!(GameFoundHandler::new(world.deps.clone()).handles(), EventType::GameFound);
        world.close().await;
    }

    #[tokio::test]
    async fn game_row_gone_does_nothing() {
        let Some(fixture) = Fixture::create().await else { return };
        assert!(fixture.handle(Uuid::new_v4()).await.is_empty());
        let handler = GameFoundHandler::new(fixture.world.deps.clone());
        assert!(matches!(handler.run(&GameFoundData::default()).await, Err(HandlerError::Permanent(_))));
        fixture.close().await;
    }

    // ---- the files of a PS3 game are on one node, the event is for any ----

    #[tokio::test]
    async fn ps3_game_of_another_node_goes_to_a_node_that_can_read_it() {
        let Some(world) = World::with(&[("app.ister.disk.directories[0].name", "games-2")]).await else { return };
        let library = world.library("GAME").await;
        let games = world.tmp.path().join("games");
        let directory = world.directory("games-1", Some(library)).await;
        world.update("directory_entity", directory, &[("path", V::from(games.to_string_lossy().into_owned()))]).await;
        let fixture = Fixture { world, library, directory, games };
        fixture.write("PS3_GAME/PARAM.SFO", &sfo(&[("TITLE", Text("Demon's Souls"))])).await;
        let game = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        let sent = events.sent::<GameFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.GameFound.games-1");
        assert_eq!(sent[0].1, event(game));
        assert_eq!(events.messages().len(), 1);
        assert_eq!(fixture.game(game).await, before);
        fixture.close().await;
    }

    // ---- PS3 folders: PARAM.SFO + ICON0.PNG ----

    #[tokio::test]
    async fn ps3_patch_version_in_the_sfo_title_is_not_part_of_the_title() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture
            .write(
                "PS3_GAME/PARAM.SFO",
                &sfo(&[("TITLE", Text("Uncharted: Drake's Fortune™\n1.02")), ("TITLE_ID", Text("NPEA00363"))]),
            )
            .await;
        // What an older scan kept.
        let game = fixture
            .ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[("title", V::from("Uncharted: Drake's Fortune™ 1.02"))])
            .await;

        let events = fixture.handle(game).await;

        assert_eq!(fixture.game(game).await.title.as_deref(), Some("Uncharted: Drake's Fortune™"));
        assert_eq!(indexed(&events), [Some(game)]);
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_title_and_title_id_come_from_param_sfo_and_icon_becomes_cover() {
        let Some(fixture) = Fixture::create().await else { return };
        let png = [0x89, b'P', b'N', b'G'];
        fixture
            .write("PS3_GAME/PARAM.SFO", &sfo(&[("TITLE", Text("Demon's\nSouls ")), ("TITLE_ID", Text("BLUS30443"))]))
            .await;
        fixture.write("PS3_GAME/ICON0.PNG", &png).await;
        let game = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        let saved = fixture.game(game).await;
        assert_eq!(saved.title.as_deref(), Some("Demon's Souls"), "newlines folded, stripped");
        assert_eq!(saved.title_id.as_deref(), Some("BLUS30443"));
        assert!(saved.date_updated > before.date_updated);
        assert_eq!(saved.manifest_matched_by, None, "the manifest is not asked for a PS3 game");
        assert_eq!(indexed(&events), [Some(game)]);
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        let (queue, image) = &images[0];
        assert_eq!(queue, "app.ister.server.ImageFound.node-a-cache-directory");
        assert_eq!(image.directory_entity_id, Some(fixture.world.cache_directory.id));
        assert_eq!(image.image_type, Some(ImageType::Cover));
        assert_eq!(image.language, None);
        assert_eq!(image.source_uri, Some(format!("ps3sfo://{game}/ICON0.PNG")));
        assert_eq!(image.game_entity_id, Some(game));
        assert_eq!(image.movie_entity_id, None);
        let stored = image.path.clone().unwrap();
        assert!(stored.starts_with(&format!("{}/games/{game}/", fixture.world.cache_directory.path)));
        assert!(stored.ends_with(".png"));
        assert_eq!(tokio::fs::read(&stored).await.unwrap(), png);
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_wrapper_folder_between_root_and_marker_is_kept() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture
            .write(
                "Disc1/PS3_GAME/PARAM.SFO",
                &sfo(&[("TITLE", Text("Demon's Souls")), ("TITLE_ID", Text("BLUS30443"))]),
            )
            .await;
        // Not the one of this game: the wrapper folder is part of the path.
        fixture.write("PS3_GAME/ICON0.PNG", &[1]).await;
        let game = fixture.ps3_game("Disc1/PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;

        let events = fixture.handle(game).await;

        assert_eq!(fixture.game(game).await.title_id.as_deref(), Some("BLUS30443"));
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert!(!fixture.world.cache_path().exists(), "nothing was written into the cache");
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_unchanged_sfo_values_do_not_save() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture
            .write("PS3_GAME/PARAM.SFO", &sfo(&[("TITLE", Text("Demon's Souls")), ("TITLE_ID", Text("BLUS30443"))]))
            .await;
        fixture.write("PS3_GAME/ICON0.PNG", &[1]).await;
        let game = fixture
            .ps3_game(
                "PS3_GAME/USRDIR/EBOOT.BIN",
                &[("title", V::from("Demon's Souls")), ("title_id", V::from("BLUS30443"))],
            )
            .await;
        fixture.world.image("game_entity_id", game, "COVER", false).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        assert!(events.is_empty());
        assert_eq!(fixture.game(game).await, before);
        assert!(!fixture.world.cache_path().exists());
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_sfo_without_title_keys_changes_nothing() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.write("PS3_GAME/PARAM.SFO", &sfo(&[("PARENTAL_LEVEL", Number(9))])).await;
        let game = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;
        fixture.world.image("game_entity_id", game, "UNKNOWN", false).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        let after = fixture.game(game).await;
        assert_eq!((after.title.as_deref(), after.title_id.as_deref()), (None, None));
        assert_eq!(after, before);
        assert!(events.is_empty());
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_garbage_sfo_is_logged_not_fatal_and_icon_still_copied() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.write("PS3_GAME/PARAM.SFO", b"garbage").await;
        fixture.write("PS3_GAME/ICON0.PNG", &[1]).await;
        let game = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        assert_eq!(fixture.game(game).await, before);
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.image_type, Some(ImageType::Cover));
        assert_eq!(images[0].1.language, None);
        assert_eq!(events.messages().len(), 1);
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_trophy_icons_do_not_stop_the_icon_becoming_the_cover() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.write("PS3_GAME/ICON0.PNG", &[1]).await;
        let game = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;
        fixture.world.image("game_entity_id", game, "ICON", false).await;

        let events = fixture.handle(game).await;

        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.image_type, Some(ImageType::Cover));
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_unreadable_sfo_is_logged_not_fatal() {
        let Some(fixture) = Fixture::create().await else { return };
        // No PARAM.SFO and no ICON0.PNG on the disk at all.
        let game = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        assert!(events.is_empty());
        assert_eq!(fixture.game(game).await, before);
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_icon_copy_failure_is_logged_not_fatal() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.write("PS3_GAME/PARAM.SFO", &sfo(&[("TITLE", Text("Demon's Souls"))])).await;
        fixture.write("PS3_GAME/ICON0.PNG", &[1]).await;
        // A cache directory nothing can be written into: its path runs through a file.
        let blocker = fixture.world.tmp.path().join("blocker");
        tokio::fs::write(&blocker, b"x").await.unwrap();
        let unusable = blocker.join("cache").to_string_lossy().into_owned();
        let cache = fixture.world.cache_directory.id;
        fixture.world.update("directory_entity", cache, &[("path", V::from(unusable))]).await;
        let game = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;

        let events = fixture.handle(game).await;

        assert_eq!(
            fixture.game(game).await.title.as_deref(),
            Some("Demon's Souls"),
            "the SFO result survives the icon failure"
        );
        assert_eq!(indexed(&events), [Some(game)]);
        assert!(events.sent::<ImageFoundData>().is_empty());
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_icon_read_failure_is_logged_not_fatal() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.write("PS3_GAME/PARAM.SFO", &sfo(&[("TITLE", Text("X"))])).await;
        // Exists, but cannot be read as a file.
        tokio::fs::create_dir_all(fixture.root().join("PS3_GAME/ICON0.PNG")).await.unwrap();
        let game = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[]).await;

        let events = fixture.handle(game).await;

        assert_eq!(fixture.game(game).await.title.as_deref(), Some("X"));
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert!(!fixture.world.cache_path().exists());
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_entry_path_without_marker_skips_sfo_and_icon() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.write("PS3_GAME/PARAM.SFO", &sfo(&[("TITLE", Text("Demon's Souls"))])).await;
        fixture.write("PS3_GAME/ICON0.PNG", &[1]).await;
        let game = fixture.ps3_game("USRDIR/EBOOT.BIN", &[]).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        assert!(events.is_empty());
        assert_eq!(fixture.game(game).await, before);
        fixture.close().await;
    }

    #[tokio::test]
    async fn ps3_without_root_path_or_directory_skips_sfo_and_icon() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.write("PS3_GAME/PARAM.SFO", &sfo(&[("TITLE", Text("Demon's Souls"))])).await;
        fixture.write("PS3_GAME/ICON0.PNG", &[1]).await;
        let no_root = fixture.ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[("root_path", V::Null)]).await;
        let no_directory = fixture
            .ps3_game("PS3_GAME/USRDIR/EBOOT.BIN", &[("name", V::from("Other")), ("directory_entity_id", V::Null)])
            .await;
        let before = (fixture.game(no_root).await, fixture.game(no_directory).await);

        assert!(fixture.handle(no_root).await.is_empty());
        assert!(fixture.handle(no_directory).await.is_empty());

        assert_eq!((fixture.game(no_root).await, fixture.game(no_directory).await), before);
        fixture.close().await;
    }

    // ---- PC / Steam: Ludusavi save paths ----

    async fn with_manifest(server: &MockServer) -> Option<Fixture> {
        Fixture::with(&[
            ("app.ister.worker.ludusavi.manifest-url", &format!("{}/manifest.yaml", server.uri())),
            ("app.ister.worker.steam-artwork.enabled", "false"),
        ])
        .await
    }

    #[tokio::test]
    async fn steam_game_resolves_save_paths_by_steam_app_id() {
        let server = manifest_server().await;
        let Some(fixture) = with_manifest(&server).await else { return };
        let game = fixture.pc_game("STEAM", "Stardew Valley", &[("steam_app_id", V::from(413150_i64))]).await;

        let events = fixture.handle(game).await;

        let saved = fixture.game(game).await;
        let expected = [SavePath::new("<winAppData>/StardewValley/Saves", Some("windows"))];
        assert_eq!(saved.manifest_save_paths, Some(save_paths::to_json(&expected)));
        assert_eq!(save_paths::from_json(saved.manifest_save_paths.as_deref()), expected);
        assert!(saved.steam_cloud);
        assert_eq!(saved.manifest_matched_by.as_deref(), Some("STEAM_ID"));
        assert_eq!(indexed(&events), [Some(game)]);
        assert_eq!(events.messages().len(), 1);
        // The manifest is kept where every node finds it.
        assert!(fixture.world.cache_path().join("ludusavi/manifest.yaml").exists());
        fixture.close().await;
    }

    #[tokio::test]
    async fn pc_game_falls_back_to_folder_name_when_display_title_does_not_match() {
        let server = manifest_server().await;
        let Some(fixture) = with_manifest(&server).await else { return };
        let game = fixture
            .pc_game("PC_PORTABLE_ZIP", "Celeste", &[("title", V::from("Celeste - Farewell Edition"))])
            .await;

        let _events = fixture.handle(game).await;

        let saved = fixture.game(game).await;
        assert_eq!(saved.manifest_matched_by.as_deref(), Some("TITLE"));
        assert!(!saved.steam_cloud);
        assert_eq!(save_paths::from_json(saved.manifest_save_paths.as_deref()), [SavePath::new("<base>/Saves", None)]);
        fixture.close().await;
    }

    #[tokio::test]
    async fn pc_game_without_a_match_is_marked_none() {
        let server = manifest_server().await;
        let Some(fixture) = with_manifest(&server).await else { return };
        let game = fixture.pc_game("PC_LINUX_INSTALLER", "Unknown Indie", &[]).await;

        let events = fixture.handle(game).await;

        let saved = fixture.game(game).await;
        assert_eq!(saved.manifest_save_paths, None);
        assert_eq!(saved.manifest_matched_by.as_deref(), Some("NONE"));
        assert_eq!(indexed(&events), [Some(game)]);
        fixture.close().await;
    }

    #[tokio::test]
    async fn pc_game_already_marked_none_is_not_saved_again() {
        let server = manifest_server().await;
        let Some(fixture) = with_manifest(&server).await else { return };
        let game =
            fixture.pc_game("PC_LINUX_PORTABLE", "Unknown Indie", &[("manifest_matched_by", V::from("NONE"))]).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        assert!(events.is_empty());
        assert_eq!(fixture.game(game).await, before);
        fixture.close().await;
    }

    #[tokio::test]
    async fn manifest_entry_disappearing_clears_the_resolved_paths() {
        let server = manifest_server().await;
        let Some(fixture) = with_manifest(&server).await else { return };
        let game = fixture
            .pc_game(
                "STEAM",
                "Gone Game",
                &[
                    ("steam_app_id", V::from(1_i64)),
                    ("manifest_save_paths", V::from(r#"[{"path":"<base>/old","os":null}]"#)),
                    ("steam_cloud", V::from(true)),
                    ("manifest_matched_by", V::from("STEAM_ID")),
                ],
            )
            .await;

        let _events = fixture.handle(game).await;

        let saved = fixture.game(game).await;
        assert_eq!(saved.manifest_save_paths, None);
        assert!(!saved.steam_cloud);
        assert_eq!(saved.manifest_matched_by.as_deref(), Some("NONE"));
        fixture.close().await;
    }

    #[tokio::test]
    async fn admin_save_paths_are_not_touched_by_the_manifest() {
        let server = manifest_server().await;
        let Some(fixture) = with_manifest(&server).await else { return };
        let custom = r#"[{"path":"<home>/custom","os":"linux"}]"#;
        let game = fixture
            .pc_game(
                "STEAM",
                "Stardew Valley",
                &[("steam_app_id", V::from(413150_i64)), ("save_paths", V::from(custom))],
            )
            .await;

        let _events = fixture.handle(game).await;

        let saved = fixture.game(game).await;
        assert_eq!(saved.save_paths.as_deref(), Some(custom));
        assert_eq!(
            saved.manifest_save_paths,
            Some(save_paths::to_json(&[SavePath::new("<winAppData>/StardewValley/Saves", Some("windows"))]))
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn rom_uses_neither_sfo_nor_the_manifest_and_changes_nothing() {
        let server = manifest_server().await;
        let Some(fixture) = with_manifest(&server).await else { return };
        let game = fixture.pc_game("ROM", "Super Metroid", &[]).await;
        let before = fixture.game(game).await;

        let events = fixture.handle(game).await;

        assert!(events.is_empty());
        assert_eq!(fixture.game(game).await, before);
        assert!(server.received_requests().await.unwrap().is_empty());
        fixture.close().await;
    }

    // ---- Steam artwork ----

    /// What the game's row says, once the test knows which database and which game.
    type Looking = Arc<Mutex<Option<(sqlx::PgPool, Uuid)>>>;

    /// Answers every request with a small body, after noting what the game's row said at
    /// that moment.
    async fn cdn_that_looks_at_the_row(looking: Looking) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let noted = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let mut request = [0_u8; 2048];
                let _ = stream.read(&mut request).await;
                let (pool, id) = looking.lock().unwrap().clone().expect("a game to look at");
                let matched: Option<String> =
                    sqlx::query_scalar("select manifest_matched_by from game_entity where id = $1")
                        .bind(id)
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                noted.lock().unwrap().push(matched);
                let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\nconnection: close\r\n\r\njpg";
                let _ = stream.write_all(answer).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("http://{address}"), seen)
    }

    #[tokio::test]
    async fn the_steam_downloads_wait_for_the_commit() {
        let looking: Looking = Arc::new(Mutex::new(None));
        let (cdn, seen) = cdn_that_looks_at_the_row(looking.clone()).await;
        let Some(plain) = Fixture::with(&[("app.ister.worker.steam-artwork.cdn-base", &cdn)]).await else { return };
        let game = plain.pc_game("STEAM", "Portal 2", &[("steam_app_id", V::from(620_i64))]).await;
        *looking.lock().unwrap() = Some((plain.world.pool().clone(), game));

        let events = plain.handle(game).await;

        assert_eq!(
            *seen.lock().unwrap(),
            [Some("NONE".to_string()), Some("NONE".to_string())],
            "both downloads saw the committed row"
        );
        assert_eq!(events.messages()[0].type_id, "app.ister.core.eventdata.SearchIndexRequestedData");
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].1.image_type, Some(ImageType::Cover));
        assert_eq!(images[0].1.source_uri, Some(format!("steam://{cdn}/620/library_600x900.jpg")));
        assert_eq!(images[0].1.language, None);
        assert_eq!(images[0].1.game_entity_id, Some(game));
        assert_eq!(images[1].1.image_type, Some(ImageType::Background));
        assert_eq!(images[1].1.source_uri, Some(format!("steam://{cdn}/620/library_hero.jpg")));
        assert_eq!(tokio::fs::read(images[1].1.path.clone().unwrap()).await.unwrap(), b"jpg");
        plain.close().await;
    }

    #[tokio::test]
    async fn a_missing_cover_does_not_stop_the_background_and_artwork_of_its_own_stops_both() {
        let cdn = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/620/library_hero.jpg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpg".to_vec()))
            .mount(&cdn)
            .await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(404)).mount(&cdn).await;
        let Some(fixture) = Fixture::with(&[("app.ister.worker.steam-artwork.cdn-base", &cdn.uri())]).await else {
            return;
        };
        let game = fixture
            .pc_game(
                "STEAM",
                "Portal 2",
                &[("steam_app_id", V::from(620_i64)), ("manifest_matched_by", V::from("NONE"))],
            )
            .await;
        fixture.world.image("game_entity_id", game, "ICON", false).await;

        let events = fixture.handle(game).await;

        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.image_type, Some(ImageType::Background));
        assert_eq!(events.messages().len(), 1, "nothing on the row changed");
        assert_eq!(cdn.received_requests().await.unwrap().len(), 2);

        fixture.world.image("game_entity_id", game, "COVER", false).await;
        assert!(fixture.handle(game).await.is_empty());
        assert_eq!(cdn.received_requests().await.unwrap().len(), 2);
        fixture.close().await;
    }

    #[tokio::test]
    async fn a_failure_of_the_cache_store_is_swallowed() {
        let cdn = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&cdn).await;
        let Some(fixture) = Fixture::with(&[("app.ister.worker.steam-artwork.cdn-base", &cdn.uri())]).await else {
            return;
        };
        sqlx::query("delete from directory_entity where id = $1")
            .bind(fixture.world.cache_directory.id)
            .execute(fixture.world.pool())
            .await
            .unwrap();
        let game = fixture.pc_game("STEAM", "Portal 2", &[("steam_app_id", V::from(620_i64))]).await;

        let events = fixture.handle(game).await;

        assert_eq!(fixture.game(game).await.manifest_matched_by.as_deref(), Some("NONE"));
        assert_eq!(indexed(&events), [Some(game)]);
        assert_eq!(events.messages().len(), 1);
        fixture.close().await;
    }
}
