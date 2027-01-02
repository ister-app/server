//! What somebody who runs the server on their own computer chooses: its name, whether the
//! rest of the house may reach it, and where their media is.
//!
//! A cluster is configured by whoever deploys it, in files and environment variables. Here
//! the choices are made in an app, so they are kept in a file in the data directory and put
//! on top of the configuration at every start. Changing them starts the server anew inside
//! the process, which takes a moment and needs nobody's help.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use ister_config::Config;
use ister_web::Principal;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

/// The kinds of library the server knows.
pub const LIBRARY_TYPES: &[&str] = &["MOVIE", "SHOW", "MUSIC", "BOOK", "PODCAST", "COMIC", "GAME", "PHOTO"];
/// A library of this kind needs no folder: what is in it is downloaded by the server.
const WITHOUT_FOLDER: &str = "PODCAST";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// What the players show as the name of the server.
    pub name: Option<String>,
    /// Whether other devices in the house may reach the server, or this computer only.
    pub on_network: bool,
    /// Where those devices reach it, e.g. `http://192.168.1.5:8080`.
    pub address: Option<String>,
    /// The API read access token of themoviedb.org; without it there are no posters or
    /// descriptions.
    pub tmdb_api_key: Option<String>,
    pub libraries: Vec<LibrarySettings>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LibrarySettings {
    pub name: String,
    /// One of [`LIBRARY_TYPES`].
    #[serde(rename = "type")]
    pub kind: String,
    /// The folders on this computer that hold what is in the library.
    pub folders: Vec<String>,
}

fn filled(text: &Option<String>) -> Option<&str> {
    text.as_deref().map(str::trim).filter(|text| !text.is_empty())
}

impl Settings {
    /// The settings in `file`; those of a fresh server when there is no file yet.
    pub fn load(file: &Path) -> anyhow::Result<Self> {
        match std::fs::read(file) {
            Ok(text) => serde_json::from_slice(&text)
                .map_err(|error| anyhow::anyhow!("{} cannot be read: {error}", file.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(anyhow::Error::from(error).context(format!("reading {}", file.display()))),
        }
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        let partial = file.with_extension("partial");
        std::fs::write(&partial, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(partial, file)
    }

    /// As it is kept: without space around the texts, a type in capitals, no folder twice.
    pub fn tidy(mut self) -> Self {
        self.name = filled(&self.name).map(str::to_string);
        self.address = filled(&self.address).map(|address| address.trim_end_matches('/').to_string());
        self.tmdb_api_key = filled(&self.tmdb_api_key).map(str::to_string);
        for library in &mut self.libraries {
            library.name = library.name.trim().to_string();
            library.kind = library.kind.trim().to_ascii_uppercase();
            let mut seen = BTreeSet::new();
            library.folders = std::mem::take(&mut library.folders)
                .into_iter()
                .map(|folder| one_spelling(&folder))
                .filter(|folder| !folder.is_empty() && seen.insert(folder.clone()))
                .collect();
        }
        self
    }

    /// Why these settings cannot be, in words for the person who chose them. Checked before
    /// they are kept: a server that cannot start with its settings cannot be put right from
    /// the app any more.
    pub fn problem(&self, folder_exists: impl Fn(&Path) -> bool) -> Option<String> {
        if let Some(address) = &self.address
            && !(address.starts_with("http://") || address.starts_with("https://"))
        {
            return Some(format!("The address {address} does not start with http:// or https://"));
        }
        let mut names = BTreeSet::new();
        let mut folders = BTreeSet::new();
        for library in &self.libraries {
            if library.name.is_empty() || library.name.len() > 255 {
                return Some("A library has a name of 1 to 255 characters".into());
            }
            if !names.insert(library.name.to_lowercase()) {
                return Some(format!("Two libraries are named {}", library.name));
            }
            if !LIBRARY_TYPES.contains(&library.kind.as_str()) {
                return Some(format!("Library {} is of a kind this server does not know: {}", library.name, library.kind));
            }
            if library.folders.is_empty() && library.kind != WITHOUT_FOLDER {
                return Some(format!("Library {} has no folder", library.name));
            }
            for folder in &library.folders {
                let path = Path::new(folder);
                if !path.is_absolute() {
                    return Some(format!("{folder} is not a whole path"));
                }
                if !folder_exists(path) {
                    return Some(format!("{folder} is not a folder on this computer"));
                }
                if !folders.insert(folder.clone()) {
                    return Some(format!("{folder} is in two libraries"));
                }
            }
        }
        None
    }

    /// Puts the settings on top of the configuration.
    pub fn apply(&self, config: &mut Config) -> anyhow::Result<()> {
        if let Some(name) = &self.name {
            // Of the cluster, not of the node: directories belong to a node by its name.
            config.set("app.ister.cluster.name", name.clone());
        }
        if self.on_network {
            config.set("server.address", "");
            if let Some(address) = &self.address {
                config.set("app.ister.server.url", address.clone());
            }
        }
        if let Some(key) = &self.tmdb_api_key {
            config.set("app.ister.server.TMDB.apikey", key.clone());
        }
        let mut directory = 0;
        for (index, library) in self.libraries.iter().enumerate() {
            config.set(&format!("app.ister.disk.libraries[{index}].name"), library.name.clone());
            config.set(&format!("app.ister.disk.libraries[{index}].type"), library.kind.clone());
            for folder in &library.folders {
                let prefix = format!("app.ister.disk.directories[{directory}]");
                config.set(&format!("{prefix}.name"), directory_name(folder));
                config.set(&format!("{prefix}.path"), folder.clone());
                config.set(&format!("{prefix}.library"), library.name.clone());
                directory += 1;
            }
        }
        Ok(())
    }
}

/// A folder as it is kept: one spelling for one folder, so that it is not taken for two and
/// keeps its name in the database. Windows writes a folder with either slash; the server keeps
/// paths with forward ones.
fn one_spelling(folder: &str) -> String {
    let folder = folder.trim();
    let folder = if cfg!(windows) { folder.replace('\\', "/") } else { folder.to_string() };
    // Without the slash at the end, except where that is the whole folder: `/` or `C:/`.
    match folder.strip_suffix('/') {
        Some(shorter) if !shorter.is_empty() && !shorter.ends_with(':') => shorter.to_string(),
        _ => folder,
    }
}

/// The name a folder is known by in the database. It follows from the path alone, so a folder
/// keeps its name and what was scanned in it whatever else changes around it.
pub fn directory_name(folder: &str) -> String {
    let last = Path::new(folder).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let readable: String = last
        .chars()
        .map(|character| if character.is_ascii_alphanumeric() { character.to_ascii_lowercase() } else { '-' })
        .take(40)
        .collect();
    let readable = readable.trim_matches('-');
    let hash = crc32fast::hash(folder.as_bytes());
    if readable.is_empty() { format!("folder-{hash:08x}") } else { format!("{readable}-{hash:08x}") }
}

/// What the settings paths need: the file, and a way to start the server anew.
#[derive(Clone)]
pub struct SettingsState {
    pub file: PathBuf,
    pub restart: Arc<Notify>,
}

/// `GET` and `POST /standalone/settings`, for an administrator.
pub fn routes(state: SettingsState) -> Router {
    Router::new().route("/standalone/settings", get(read).post(write)).with_state(state)
}

fn problem(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({"message": message}))).into_response()
}

fn require_admin(principal: &Principal) -> Result<(), Response> {
    if principal.bearer && principal.is_admin() {
        Ok(())
    } else {
        Err(problem(StatusCode::FORBIDDEN, "Only an administrator may do this"))
    }
}

async fn read(State(state): State<SettingsState>, Extension(principal): Extension<Principal>) -> Response {
    if let Err(refusal) = require_admin(&principal) {
        return refusal;
    }
    match Settings::load(&state.file) {
        Ok(settings) => Json(settings).into_response(),
        Err(error) => {
            tracing::error!("{error:#}");
            problem(StatusCode::INTERNAL_SERVER_ERROR, "The settings cannot be read")
        }
    }
}

/// Keeps the settings and starts the server anew with them. The answer comes first: requests
/// under way are finished before the server stops.
async fn write(
    State(state): State<SettingsState>,
    Extension(principal): Extension<Principal>,
    Json(settings): Json<Settings>,
) -> Response {
    if let Err(refusal) = require_admin(&principal) {
        return refusal;
    }
    let settings = settings.tidy();
    if let Some(problem_text) = settings.problem(Path::is_dir) {
        return problem(StatusCode::BAD_REQUEST, &problem_text);
    }
    let unchanged = Settings::load(&state.file).is_ok_and(|kept| kept == settings);
    if !unchanged {
        if let Err(error) = settings.save(&state.file) {
            tracing::error!("The settings cannot be kept in {}: {error}", state.file.display());
            return problem(StatusCode::INTERNAL_SERVER_ERROR, "The settings cannot be kept");
        }
        tracing::info!("The settings changed; starting anew with them");
        state.restart.notify_one();
    }
    Json(serde_json::json!({"settings": settings, "restarting": !unchanged})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(name: &str, kind: &str, folders: &[&str]) -> LibrarySettings {
        LibrarySettings { name: name.into(), kind: kind.into(), folders: folders.iter().map(|f| f.to_string()).collect() }
    }

    fn absolute(name: &str) -> String {
        if cfg!(windows) { format!("C:\\media\\{name}") } else { format!("/media/{name}") }
    }

    #[test]
    fn settings_are_checked_before_they_are_kept() {
        let (films, shows) = (absolute("films"), absolute("shows"));
        let good = Settings {
            libraries: vec![library("Films", "movie ", &[&films, &films, " "]), library("Podcasts", "PODCAST", &[])],
            address: Some(" http://192.168.1.5:8080/ ".into()),
            ..Settings::default()
        }
        .tidy();
        assert_eq!(good.libraries[0].kind, "MOVIE");
        // Kept in the one spelling, which on Windows is the one with forward slashes.
        assert_eq!(good.libraries[0].folders, [one_spelling(&films)]);
        assert_eq!(good.address.as_deref(), Some("http://192.168.1.5:8080"));
        assert_eq!(good.problem(|_| true), None);
        assert!(good.problem(|_| false).unwrap().contains("is not a folder"));

        let check = |libraries: Vec<LibrarySettings>| Settings { libraries, ..Settings::default() }.tidy().problem(|_| true);
        assert!(check(vec![library("Films", "FILM", &[&films])]).unwrap().contains("does not know"));
        assert!(check(vec![library("Films", "MOVIE", &[])]).unwrap().contains("no folder"));
        assert!(check(vec![library("Films", "MOVIE", &["films"])]).unwrap().contains("not a whole path"));
        assert!(check(vec![library("", "MOVIE", &[&films])]).unwrap().contains("name"));
        let twice = vec![library("Films", "MOVIE", &[&films]), library("films", "MOVIE", &[&shows])];
        assert!(check(twice).unwrap().contains("Two libraries"));
        let shared = vec![library("Films", "MOVIE", &[&films]), library("Shows", "SHOW", &[&films])];
        assert!(check(shared).unwrap().contains("in two libraries"));
        let address = Settings { address: Some("192.168.1.5".into()), ..Settings::default() };
        assert!(address.problem(|_| true).unwrap().contains("http://"));
    }

    #[test]
    fn settings_become_configuration() {
        let (films, more, shows) = (absolute("films"), absolute("more films"), absolute("shows"));
        let settings = Settings {
            name: Some("Home".into()),
            on_network: true,
            address: Some("http://192.168.1.5:8080".into()),
            tmdb_api_key: Some("key".into()),
            libraries: vec![library("Films", "MOVIE", &[&films, &more]), library("Shows", "SHOW", &[&shows])],
        };
        let mut config = Config::with_defaults([]).unwrap();
        config.set("server.address", "127.0.0.1");
        settings.apply(&mut config).unwrap();

        assert_eq!(config.string("app.ister.cluster.name").unwrap(), "Home");
        assert_eq!(config.non_empty("server.address").unwrap(), None);
        assert_eq!(config.string("app.ister.server.url").unwrap(), "http://192.168.1.5:8080");
        assert_eq!(config.string("app.ister.server.TMDB.apikey").unwrap(), "key");
        let libraries: Vec<_> =
            config.list("app.ister.disk.libraries").iter().map(|entry| entry.string("type").unwrap()).collect();
        assert_eq!(libraries, ["MOVIE", "SHOW"]);
        let directories: Vec<_> = config
            .list("app.ister.disk.directories")
            .iter()
            .map(|entry| (entry.string("path").unwrap(), entry.string("library").unwrap()))
            .collect();
        assert_eq!(
            directories,
            [(films.clone(), "Films".to_string()), (more, "Films".to_string()), (shows, "Shows".to_string())]
        );
        let name = config.list("app.ister.disk.directories")[0].string("name").unwrap();
        assert_eq!(name, directory_name(&films));

        // Only this computer: the address stays where the server put it.
        let mut local = Config::with_defaults([]).unwrap();
        local.set("server.address", "127.0.0.1");
        Settings { address: Some("http://192.168.1.5:8080".into()), ..Settings::default() }.apply(&mut local).unwrap();
        assert_eq!(local.string("server.address").unwrap(), "127.0.0.1");
        assert_eq!(local.string("app.ister.server.url").unwrap(), "http://localhost:8080");
    }

    #[test]
    fn a_folder_keeps_its_name() {
        let name = directory_name("/media/My Films");
        assert!(name.starts_with("my-films-"), "{name}");
        assert_eq!(name, directory_name("/media/My Films"));
        assert_ne!(name, directory_name("/other/My Films"));
        assert!(directory_name("/").starts_with("folder-"));
    }

    #[test]
    fn a_folder_has_one_spelling() {
        assert_eq!(one_spelling(" /media/films/ "), "/media/films");
        assert_eq!(one_spelling("/"), "/");
        assert_eq!(one_spelling("C:/"), "C:/");
        if cfg!(windows) {
            assert_eq!(one_spelling("C:\\Users\\me\\Videos\\"), "C:/Users/me/Videos");
        }
    }

    #[test]
    fn settings_survive_the_file() {
        let file = std::env::temp_dir().join(format!("ister-settings-{}.json", uuid::Uuid::new_v4()));
        assert_eq!(Settings::load(&file).unwrap(), Settings::default());
        let settings = Settings { name: Some("Home".into()), on_network: true, ..Settings::default() };
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file).unwrap(), settings);
        std::fs::remove_file(&file).unwrap();
    }
}
