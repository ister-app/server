//! A node with a photo library for the tests of the photo routes: the world of the disk tests
//! (a database of its own, a temp directory, an in-memory bucket, a publisher that records),
//! the routes on top of it, and two people.

#![allow(dead_code)]

#[path = "../../../ister-disk/tests/common/world.rs"]
pub mod world;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use ister_db::rows::PhotoAsset;
use ister_disk::DiskDeps;
use ister_disk::store::DirectoryContext;
use ister_domain::library_access::LibraryAccess;
use ister_files::FilesDeps;
use ister_web::{Principal, Role};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use uuid::Uuid;
use world::World;

pub const CHUNK: usize = 8;

pub struct Fixture {
    pub world: World,
    pub deps: Arc<FilesDeps>,
    pub app: Router,
    /// The photo library's local directory, `<tmp>/photos`.
    pub ctx: DirectoryContext,
    pub anna: Person,
    pub bob: Person,
}

#[derive(Clone)]
pub struct Person {
    pub id: Uuid,
    pub principal: Principal,
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("no JSON: {:?}", self.text()))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

pub fn principal(subject: &str, roles: &[Role], bearer: bool) -> Principal {
    Principal {
        subject: subject.to_string(),
        roles: roles.iter().copied().collect(),
        bearer,
        name: bearer.then(|| subject.to_string()),
        email: None,
    }
}

pub fn sha256(content: &[u8]) -> String {
    Sha256::digest(content).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A JPEG of this size, in one colour.
pub fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let picture = image::RgbImage::from_pixel(width, height, image::Rgb([200, 40, 40]));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(&picture).unwrap();
    out
}

impl Fixture {
    /// `None` without a test database: the test then returns early.
    pub async fn new() -> Option<Self> {
        Self::with(&[]).await
    }

    /// With these settings on top of the ones every test has: chunks of [`CHUNK`] bytes and no
    /// free space kept back.
    pub async fn with(settings: &[(&str, &str)]) -> Option<Self> {
        let world = World::create().await?;
        let ctx = world.library_directory("PHOTO", "photos").await;
        let mut config = (*world.deps.config).clone();
        config.set("app.ister.photos.upload-chunk-size", CHUNK.to_string());
        config.set("app.ister.upload.min-free-space", "0");
        config.set("app.ister.photos.vipsthumbnail", "/nonexistent/vipsthumbnail");
        for (key, value) in settings {
            config.set(key, *value);
        }
        let disk = DiskDeps { config: Arc::new(config), ..world.deps.clone() };
        let deps = FilesDeps::new(disk, Arc::new(LibraryAccess::new()));
        let app = ister_files::photos::routes(deps.clone());
        let anna = person(&world, "Anna").await;
        let bob = person(&world, "Bob").await;
        Some(Self { world, deps, app, ctx, anna, bob })
    }

    pub async fn close(self) {
        drop(self.app);
        drop(self.deps);
        self.world.close().await;
    }

    pub fn root(&self) -> PathBuf {
        PathBuf::from(&self.ctx.directory.path)
    }

    pub async fn person(&self, name: &str) -> Person {
        person(&self.world, name).await
    }

    pub async fn request(
        &self,
        who: Option<&Principal>,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(who) = who {
            request = request.extension(who.clone());
        }
        let response = self.app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec();
        Answer { status: parts.status, headers: parts.headers, body }
    }

    pub async fn get(&self, who: &Person, uri: &str) -> Answer {
        self.request(Some(&who.principal), Method::GET, uri, &[], Vec::new()).await
    }

    pub async fn get_with(&self, who: &Person, uri: &str, headers: &[(&str, &str)]) -> Answer {
        self.request(Some(&who.principal), Method::GET, uri, headers, Vec::new()).await
    }

    pub async fn post_json(&self, who: &Person, uri: &str, body: Value) -> Answer {
        let headers = [("content-type", "application/json")];
        self.request(Some(&who.principal), Method::POST, uri, &headers, body.to_string().into_bytes()).await
    }

    /// A raw body with its length told, as a client sends a chunk.
    pub async fn post_bytes(&self, who: &Person, uri: &str, body: &[u8]) -> Answer {
        let length = body.len().to_string();
        self.request(Some(&who.principal), Method::POST, uri, &[("content-length", &length)], body.to_vec()).await
    }

    pub async fn post(&self, who: &Person, uri: &str) -> Answer {
        self.request(Some(&who.principal), Method::POST, uri, &[], Vec::new()).await
    }

    /// A photo of the library as the scan registers it: the file on disk and its row. The
    /// first segment of `relative` is its root, which is made when it is not there.
    pub async fn photo(&self, relative: &str, content: &[u8]) -> PhotoAsset {
        let path = self.world.write(&self.ctx, relative, content);
        let size = content.len() as i64;
        let asset = ister_disk::scan::register_photo(&self.world.deps, &self.ctx, &path, size, None).await.unwrap();
        self.world.sent();
        asset.expect("a photo")
    }

    /// Makes a person the owner of a root of the library.
    pub async fn own(&self, root_name: &str, owner: &Person) {
        self.world
            .execute(&format!(
                "update photo_root_entity set owner_user_entity_id = '{}' where name = '{root_name}'",
                owner.id
            ))
            .await;
    }

    /// Stores a preview for a photo in the cache directory, as reading the photo does.
    pub async fn preview(&self, asset: &PhotoAsset, content: &[u8]) {
        let path = Path::new(&self.world.cache.path).join(format!("photo-previews/{}.jpg", asset.id));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        self.world
            .execute(&format!(
                "update photo_asset_entity set preview_path = '{}', preview_directory_entity_id = '{}' where id = '{}'",
                path.display(),
                self.world.cache.id,
                asset.id
            ))
            .await;
    }

    pub async fn asset(&self, id: Uuid) -> PhotoAsset {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {} from photo_asset_entity where id = $1",
            PhotoAsset::COLUMNS
        )))
        .bind(id)
        .fetch_one(self.world.pool())
        .await
        .unwrap()
    }

    /// One text column of an upload's row.
    pub async fn upload_text(&self, upload_id: &str, column: &str) -> Option<String> {
        self.world.value(&format!("select {column}::text from photo_upload_entity where id = '{upload_id}'")).await
    }

    /// The staging folder of an upload in the library directory.
    pub fn staging_of(&self, upload_id: &str) -> PathBuf {
        self.root().join(".ister-upload").join(upload_id)
    }
}

async fn person(world: &World, name: &str) -> Person {
    let id = Uuid::new_v4();
    let external_id = format!("ext-{}", name.to_lowercase());
    sqlx::query(
        "insert into user_entity (id, date_created, date_updated, external_id, name, admin)
         values ($1, now(), now(), $2, $3, false)",
    )
    .bind(id)
    .bind(&external_id)
    .bind(name)
    .execute(world.pool())
    .await
    .unwrap();
    let mut principal = principal(&external_id, &[Role::User], true);
    principal.name = Some(name.to_string());
    Person { id, principal }
}
