#![allow(dead_code)]

use std::sync::Arc;

use ister_api::app::{App, BurnInSupport, ServerMeta};
use ister_api::gql::Engine;
use ister_config::Config;
use ister_core::messaging::{Broker, DeadLetters, MessageSender};
use ister_core::status::{ClusterStatus, StatusPublisher};
use ister_db::testing::TestDb;
use ister_domain::library_access::LibraryAccess;
use ister_playback::sharing::PlaybackSharing;
use ister_search::{Languages, SearchQueryService, TypesenseClient, TypesenseProperties};
use ister_web::{Principal, Role};
use serde_json::Value;
use uuid::Uuid;

pub struct Api {
    pub db: TestDb,
    pub app: Arc<App>,
    pub engine: Engine,
    pub broker: Broker,
    pub dead_letter_queue: String,
}

/// `None` without a test database.
pub async fn api() -> Option<Api> {
    api_with(|_| {}).await
}

/// As `api`, with the configuration changed first.
pub async fn api_with(configure: impl FnOnce(&mut Config)) -> Option<Api> {
    api_built(configure, |_| {}).await
}

/// As `api_with`, with the state changed before the schema is built over it.
pub async fn api_built(configure: impl FnOnce(&mut Config), change: impl FnOnce(&mut App)) -> Option<Api> {
    let db = TestDb::create().await?;
    // Without a broker a send fails, which a test that sends will notice.
    let amqp = std::env::var("ISTER_TEST_AMQP").unwrap_or_else(|_| "amqp://127.0.0.1:1/%2F".to_string());
    let broker = Broker::from_uri(&amqp);
    let sender = MessageSender::new(broker.clone());
    // A queue of its own: the cluster's dead-letter queue is shared by every test there is.
    let dead_letter_queue = format!("test.dead.{}", Uuid::new_v4().simple());
    let mut config = Config::with_defaults([]).unwrap();
    configure(&mut config);
    let library_access = Arc::new(LibraryAccess::new());
    let mut app = App {
        config: Arc::new(config.clone()),
        pool: db.pool.clone(),
        node_name: "test-node".into(),
        publisher: StatusPublisher::new(sender.clone(), "test-node"),
        dead_letters: DeadLetters::of_queue(broker.clone(), sender.clone(), dead_letter_queue.clone()),
        sender,
        meta: ServerMeta {
            cluster_name: "Test cluster".into(),
            url: "http://localhost:8080".into(),
            open_id_url: "http://issuer.test/.well-known/openid-configuration".into(),
            as_the_caller_reached_it: false,
        },
        status: Arc::new(ClusterStatus::default()),
        sharing: Arc::new(PlaybackSharing::new()),
        burn_in: BurnInSupport { text: true, bitmap: false },
        transcode_state: None,
        files: None,
        playback: Arc::new(ister_api::seams::Playback::from_config(&config, library_access.clone()).unwrap()),
        library_access,
        search: search(&config),
    };
    change(&mut app);
    let app = Arc::new(app);
    let engine = ister_api::engine(app.clone()).unwrap();
    Some(Api { db, app, engine, broker, dead_letter_queue })
}

pub fn principal(subject: &str, roles: &[Role]) -> Principal {
    Principal {
        subject: subject.to_string(),
        roles: roles.iter().copied().collect(),
        bearer: true,
        name: Some(format!("Name of {subject}")),
        email: Some(format!("{subject}@example.test")),
    }
}

pub fn user(subject: &str) -> Principal {
    principal(subject, &[Role::User])
}

pub fn admin(subject: &str) -> Principal {
    principal(subject, &[Role::User, Role::Admin])
}

impl Api {
    pub async fn run(&self, query: &str, principal: Option<&Principal>) -> Value {
        self.run_with(query, Value::Null, principal).await
    }

    pub async fn run_with(&self, query: &str, variables: Value, principal: Option<&Principal>) -> Value {
        let mut request = async_graphql::Request::new(query);
        if !variables.is_null() {
            request = request.variables(async_graphql::Variables::from_json(variables));
        }
        if let Some(principal) = principal {
            request = request.data(principal.clone());
        }
        serde_json::to_value(self.engine.schema.execute(request).await).unwrap()
    }

    /// The data of a query that must succeed.
    pub async fn data(&self, query: &str, principal: Option<&Principal>) -> Value {
        let answer = self.run(query, principal).await;
        assert!(answer.get("errors").is_none(), "{answer}");
        answer["data"].clone()
    }

    /// The classification of the first error of a query that must fail.
    pub async fn refusal(&self, query: &str, principal: Option<&Principal>) -> String {
        let answer = self.run(query, principal).await;
        answer["errors"][0]["extensions"]["classification"].as_str().unwrap_or_else(|| panic!("{answer}")).to_string()
    }

    /// The id of the row that stands for a principal, made if need be.
    pub async fn user_id(&self, principal: &Principal) -> Uuid {
        self.app.user(Some(principal)).await.unwrap().id
    }
}

pub fn search(config: &Config) -> SearchQueryService {
    let properties = TypesenseProperties::from_config(config).unwrap();
    let client = TypesenseClient::new(&properties, Languages::from_config(config).unwrap());
    SearchQueryService::new(client, properties)
}
