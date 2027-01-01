use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::stream::BoxStream;
use ister_web::{Principal, Role};
use serde::de::DeserializeOwned;

use super::Batcher;
use crate::{ApiError, ApiResult};

pub type Json = serde_json::Value;
pub type SubscriptionStream = BoxStream<'static, ApiResult<Json>>;

/// One field being resolved.
pub struct Call<'a, S> {
    pub state: &'a S,
    /// Whoever is signed in. GraphQL itself is open to anybody; a field decides.
    pub principal: Option<&'a Principal>,
    /// What the parent object resolved to; null at the root.
    pub parent: &'a Json,
    /// The arguments, as a JSON object. Enum values are their names.
    pub args: Json,
    /// For a field that many siblings ask for at once.
    pub batch: &'a Batcher,
}

impl<'a, S> Call<'a, S> {
    /// An argument that may be absent or null.
    pub fn opt<T: DeserializeOwned>(&self, name: &str) -> ApiResult<Option<T>> {
        match self.args.get(name) {
            None | Some(Json::Null) => Ok(None),
            Some(value) => {
                serde_json::from_value(value.clone()).map(Some).map_err(|_| ApiError::bad_request("Invalid argument"))
            }
        }
    }

    pub fn arg<T: DeserializeOwned>(&self, name: &str) -> ApiResult<T> {
        self.opt(name)?.ok_or_else(|| ApiError::bad_request("Invalid argument"))
    }

    /// All arguments as one value.
    pub fn args_as<T: DeserializeOwned>(&self) -> ApiResult<T> {
        serde_json::from_value(self.args.clone()).map_err(|_| ApiError::bad_request("Invalid argument"))
    }

    /// A key of the parent, hidden or not.
    pub fn parent_field<T: DeserializeOwned>(&self, name: &str) -> ApiResult<T> {
        let value = self.parent.get(name).cloned().unwrap_or(Json::Null);
        serde_json::from_value(value)
            .map_err(|error| ApiError::internal(anyhow::anyhow!("parent has no usable '{name}': {error}")))
    }

    /// The caller, who must be a user, an admin or a node.
    pub fn caller(&self) -> ApiResult<&'a Principal> {
        match self.principal {
            None => Err(ApiError::Unauthorized),
            Some(principal) if principal.has_any(&[Role::User, Role::Admin, Role::Node]) => Ok(principal),
            Some(_) => Err(ApiError::Forbidden),
        }
    }

    pub fn require_admin(&self) -> ApiResult<&'a Principal> {
        match self.principal {
            None => Err(ApiError::Unauthorized),
            Some(principal) if principal.is_admin() => Ok(principal),
            Some(_) => Err(ApiError::Forbidden),
        }
    }
}

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// An `async fn(Call<'_, S>) -> ApiResult<Json>`.
pub trait ResolverFn<'a, S: 'a>: Send + Sync {
    fn call(&self, call: Call<'a, S>) -> BoxFut<'a, ApiResult<Json>>;
}

impl<'a, S: 'a, F, Fut> ResolverFn<'a, S> for F
where
    F: Fn(Call<'a, S>) -> Fut + Send + Sync,
    Fut: Future<Output = ApiResult<Json>> + Send + 'a,
{
    fn call(&self, call: Call<'a, S>) -> BoxFut<'a, ApiResult<Json>> {
        Box::pin(self(call))
    }
}

/// An `async fn(Call<'_, S>) -> ApiResult<SubscriptionStream>`.
pub trait SubscriptionFn<'a, S: 'a>: Send + Sync {
    fn call(&self, call: Call<'a, S>) -> BoxFut<'a, ApiResult<SubscriptionStream>>;
}

impl<'a, S: 'a, F, Fut> SubscriptionFn<'a, S> for F
where
    F: Fn(Call<'a, S>) -> Fut + Send + Sync,
    Fut: Future<Output = ApiResult<SubscriptionStream>> + Send + 'a,
{
    fn call(&self, call: Call<'a, S>) -> BoxFut<'a, ApiResult<SubscriptionStream>> {
        Box::pin(self(call))
    }
}

pub(super) type Resolver<S> = Arc<dyn for<'a> ResolverFn<'a, S>>;
pub(super) type Subscriber<S> = Arc<dyn for<'a> SubscriptionFn<'a, S>>;

/// The resolvers of a schema, by type and field.
pub struct Resolvers<S> {
    pub(super) fields: HashMap<(String, String), Resolver<S>>,
    pub(super) subscriptions: HashMap<String, Subscriber<S>>,
}

impl<S> Default for Resolvers<S> {
    fn default() -> Self {
        Self { fields: HashMap::new(), subscriptions: HashMap::new() }
    }
}

impl<S: Send + Sync + 'static> Resolvers<S> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn query(&mut self, name: &str, resolver: impl for<'a> ResolverFn<'a, S> + 'static) -> &mut Self {
        self.field("Query", name, resolver)
    }

    pub fn mutation(&mut self, name: &str, resolver: impl for<'a> ResolverFn<'a, S> + 'static) -> &mut Self {
        self.field("Mutation", name, resolver)
    }

    /// A field of a type that is not simply a key of what its parent resolved to.
    pub fn field(&mut self, ty: &str, name: &str, resolver: impl for<'a> ResolverFn<'a, S> + 'static) -> &mut Self {
        let replaced = self.fields.insert((ty.to_string(), name.to_string()), Arc::new(resolver));
        assert!(replaced.is_none(), "two resolvers for {ty}.{name}");
        self
    }

    pub fn subscription(&mut self, name: &str, resolver: impl for<'a> SubscriptionFn<'a, S> + 'static) -> &mut Self {
        let replaced = self.subscriptions.insert(name.to_string(), Arc::new(resolver));
        assert!(replaced.is_none(), "two resolvers for Subscription.{name}");
        self
    }

    pub fn has(&self, ty: &str, name: &str) -> bool {
        if ty == "Subscription" {
            return self.subscriptions.contains_key(name);
        }
        self.fields.contains_key(&(ty.to_string(), name.to_string()))
    }
}
