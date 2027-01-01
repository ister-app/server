use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use async_graphql::dynamic::{
    Enum, EnumItem, Field, FieldFuture, FieldValue, InputObject, InputValue, Interface, InterfaceField, Object,
    Scalar, Schema, Subscription, SubscriptionField, SubscriptionFieldFuture, TypeRef, Union,
};
use async_graphql::parser::types::{
    BaseType, ConstDirective, FieldDefinition, InputValueDefinition, ServiceDocument, Type, TypeKind,
    TypeSystemDefinition,
};
use async_graphql::extensions::{Extension, ExtensionContext, ExtensionFactory, NextPrepareRequest, NextResolve, ResolveInfo,
};
use async_graphql::{ErrorExtensions, Name, PathSegment, Positioned, ServerResult, Value};
use futures_util::StreamExt;
use ister_web::Principal;

use super::resolvers::{Call, Json, Resolver, Resolvers, Subscriber};
use super::Batcher;
use super::TYPENAME;
use crate::ApiError;

/// Gives the error of a resolver the path of its field; the executor leaves that out.
struct ErrorPaths;

impl ExtensionFactory for ErrorPaths {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(ErrorPaths)
    }
}

#[async_trait::async_trait]
impl Extension for ErrorPaths {
    /// Every request batches for itself.
    async fn prepare_request(
        &self,
        ctx: &ExtensionContext<'_>,
        request: async_graphql::Request,
        next: NextPrepareRequest<'_>,
    ) -> ServerResult<async_graphql::Request> {
        next.run(ctx, request.data(Batcher::default())).await
    }

    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        let path: Vec<PathSegment> = info
            .path_node
            .to_string_vec()
            .into_iter()
            .map(|segment| segment.parse::<usize>().map_or(PathSegment::Field(segment), PathSegment::Index))
            .collect();
        next.run(ctx, info).await.map_err(|mut error| {
            if error.path.is_empty() {
                error.path = path;
            }
            error
        })
    }
}

const BUILT_IN_SCALARS: &[&str] = &["ID", "String", "Int", "Float", "Boolean"];

/// How a value of a named type leaves a resolver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A scalar or an enum: the JSON is the value.
    Leaf,
    Object,
    /// A union or interface: the JSON says which type it is.
    Abstract,
}

/// A schema with its resolvers, ready to execute requests.
pub struct Engine {
    pub schema: Schema,
    /// Fields of Query, Mutation and Subscription nobody resolves yet, as `Type.field`.
    pub unresolved: Vec<String>,
}

/// Builds the schema of `sdl` and attaches `resolvers`. A resolver for a field the schema does
/// not have is an error: it would never be called.
pub fn build<S: Send + Sync + 'static>(sdl: &str, resolvers: Resolvers<S>, state: Arc<S>) -> anyhow::Result<Engine> {
    let document: ServiceDocument = async_graphql::parser::parse_schema(sdl)?;
    let mut kinds: HashMap<String, Kind> = BUILT_IN_SCALARS.iter().map(|name| (name.to_string(), Kind::Leaf)).collect();
    let mut roots = (None, None, None);
    for definition in &document.definitions {
        match definition {
            TypeSystemDefinition::Type(ty) => {
                let kind = match &ty.node.kind {
                    TypeKind::Scalar | TypeKind::Enum(_) | TypeKind::InputObject(_) => Kind::Leaf,
                    TypeKind::Object(_) => Kind::Object,
                    TypeKind::Interface(_) | TypeKind::Union(_) => Kind::Abstract,
                };
                kinds.insert(ty.node.name.node.to_string(), kind);
            }
            TypeSystemDefinition::Schema(schema) => {
                let name = |root: &Option<Positioned<Name>>| root.as_ref().map(|name| name.node.to_string());
                roots = (name(&schema.node.query), name(&schema.node.mutation), name(&schema.node.subscription));
            }
            TypeSystemDefinition::Directive(_) => {}
        }
    }
    let query = roots.0.unwrap_or_else(|| "Query".to_string());
    let mutation = roots.1.or_else(|| kinds.contains_key("Mutation").then(|| "Mutation".to_string()));
    let subscription = roots.2.or_else(|| kinds.contains_key("Subscription").then(|| "Subscription".to_string()));
    let kinds = Arc::new(kinds);

    let mut builder = Schema::build(&query, mutation.as_deref(), subscription.as_deref()).data(state).extension(ErrorPaths);
    let mut known_fields: BTreeSet<(String, String)> = BTreeSet::new();
    let mut unresolved = Vec::new();

    for definition in &document.definitions {
        let TypeSystemDefinition::Type(ty) = definition else { continue };
        let ty = &ty.node;
        let type_name = ty.name.node.to_string();
        let description = ty.description.as_ref().map(|text| text.node.clone());
        match &ty.kind {
            TypeKind::Scalar => {
                let mut scalar = Scalar::new(&type_name);
                if let Some(text) = description {
                    scalar = scalar.description(text);
                }
                builder = builder.register(scalar);
            }
            TypeKind::Enum(definition) => {
                let mut item_type = Enum::new(&type_name);
                if let Some(text) = description {
                    item_type = item_type.description(text);
                }
                for value in &definition.values {
                    let mut item = EnumItem::new(value.node.value.node.as_str());
                    if let Some(text) = &value.node.description {
                        item = item.description(text.node.clone());
                    }
                    if let Some(reason) = deprecation(&value.node.directives) {
                        item = item.deprecation(reason.as_deref());
                    }
                    item_type = item_type.item(item);
                }
                builder = builder.register(item_type);
            }
            TypeKind::InputObject(definition) => {
                let mut input = InputObject::new(&type_name);
                if let Some(text) = description {
                    input = input.description(text);
                }
                for field in &definition.fields {
                    input = input.field(input_value(&field.node));
                }
                builder = builder.register(input);
            }
            TypeKind::Union(definition) => {
                let mut union = Union::new(&type_name);
                if let Some(text) = description {
                    union = union.description(text);
                }
                for member in &definition.members {
                    union = union.possible_type(member.node.as_str());
                }
                builder = builder.register(union);
            }
            TypeKind::Interface(definition) => {
                let mut interface = Interface::new(&type_name);
                if let Some(text) = description {
                    interface = interface.description(text);
                }
                for implemented in &definition.implements {
                    interface = interface.implement(implemented.node.as_str());
                }
                for field in &definition.fields {
                    let field = &field.node;
                    let mut interface_field = InterfaceField::new(field.name.node.as_str(), type_ref(&field.ty.node));
                    if let Some(text) = &field.description {
                        interface_field = interface_field.description(text.node.clone());
                    }
                    for argument in &field.arguments {
                        interface_field = interface_field.argument(input_value(&argument.node));
                    }
                    interface = interface.field(interface_field);
                }
                builder = builder.register(interface);
            }
            TypeKind::Object(definition) if Some(&type_name) == subscription.as_ref() => {
                let mut object = Subscription::new(&type_name);
                if let Some(text) = description {
                    object = object.description(text);
                }
                for field in &definition.fields {
                    let field_name = field.node.name.node.to_string();
                    known_fields.insert((type_name.clone(), field_name.clone()));
                    let subscriber = resolvers.subscriptions.get(&field_name).cloned();
                    if subscriber.is_none() {
                        unresolved.push(format!("{type_name}.{field_name}"));
                    }
                    object = object.field(subscription_field(&field.node, subscriber, kinds.clone()));
                }
                builder = builder.register(object);
            }
            TypeKind::Object(definition) => {
                let is_root = type_name == query || Some(&type_name) == mutation.as_ref();
                let mut object = Object::new(&type_name);
                if let Some(text) = description {
                    object = object.description(text);
                }
                for implemented in &definition.implements {
                    object = object.implement(implemented.node.as_str());
                }
                for field in &definition.fields {
                    let field_name = field.node.name.node.to_string();
                    known_fields.insert((type_name.clone(), field_name.clone()));
                    let resolver = resolvers.fields.get(&(type_name.clone(), field_name.clone())).cloned();
                    if is_root && resolver.is_none() {
                        unresolved.push(format!("{type_name}.{field_name}"));
                    }
                    object = object.field(object_field(&type_name, &field.node, resolver, is_root, kinds.clone()));
                }
                builder = builder.register(object);
            }
        }
    }

    let mut strays: Vec<String> = resolvers
        .fields
        .keys()
        .filter(|key| !known_fields.contains(*key))
        .map(|(ty, field)| format!("{ty}.{field}"))
        .chain(
            resolvers
                .subscriptions
                .keys()
                .filter(|name| !known_fields.contains(&(subscription.clone().unwrap_or_default(), name.to_string())))
                .map(|name| format!("Subscription.{name}")),
        )
        .collect();
    strays.sort();
    if !strays.is_empty() {
        anyhow::bail!("resolvers for fields the schema does not have: {}", strays.join(", "));
    }
    unresolved.sort();
    let schema = builder.finish().map_err(|error| anyhow::anyhow!("the schema does not hold together: {error}"))?;
    Ok(Engine { schema, unresolved })
}

fn type_ref(ty: &Type) -> TypeRef {
    let inner = match &ty.base {
        BaseType::Named(name) => TypeRef::Named(name.to_string().into()),
        BaseType::List(item) => TypeRef::List(Box::new(type_ref(item))),
    };
    if ty.nullable { inner } else { TypeRef::NonNull(Box::new(inner)) }
}

fn input_value(definition: &InputValueDefinition) -> InputValue {
    let mut value = InputValue::new(definition.name.node.as_str(), type_ref(&definition.ty.node));
    if let Some(text) = &definition.description {
        value = value.description(text.node.clone());
    }
    if let Some(default) = &definition.default_value {
        value = value.default_value(default.node.clone());
    }
    value
}

/// `Some(reason)` for a `@deprecated` definition.
fn deprecation(directives: &[Positioned<ConstDirective>]) -> Option<Option<String>> {
    let directive = directives.iter().find(|directive| directive.node.name.node == "deprecated")?;
    let reason = directive.node.arguments.iter().find(|(name, _)| name.node == "reason").and_then(|(_, value)| {
        match &value.node {
            Value::String(text) => Some(text.clone()),
            _ => None,
        }
    });
    Some(reason)
}

fn graphql_error(error: ApiError) -> async_graphql::Error {
    if let ApiError::Internal(cause) = &error {
        tracing::error!("A resolver failed: {cause:#}");
    }
    async_graphql::Error::new(error.public_message()).extend_with(|_, extensions| {
        extensions.set("classification", error.classification());
    })
}

/// Turns the JSON a resolver gave into what the executor wants for a field of type `ty`.
fn field_value(json: Json, ty: &TypeRef, kinds: &HashMap<String, Kind>) -> async_graphql::Result<Option<FieldValue<'static>>> {
    if json.is_null() {
        return Ok(None);
    }
    match ty {
        TypeRef::NonNull(inner) => field_value(json, inner, kinds),
        TypeRef::List(item) => {
            let Json::Array(items) = json else {
                return Err(async_graphql::Error::new("INTERNAL_ERROR"));
            };
            let mut values = Vec::with_capacity(items.len());
            for item_json in items {
                values.push(field_value(item_json, item, kinds)?.unwrap_or(FieldValue::NULL));
            }
            Ok(Some(FieldValue::list(values)))
        }
        TypeRef::Named(name) => match kinds.get(name.as_ref()).copied().unwrap_or(Kind::Leaf) {
            Kind::Leaf => Ok(Some(FieldValue::value(Value::from_json(json)?))),
            Kind::Object => Ok(Some(FieldValue::owned_any(json))),
            Kind::Abstract => {
                let Some(concrete) = json.get(TYPENAME).and_then(Json::as_str).map(str::to_string) else {
                    tracing::error!("A value of {name} does not say which type it is");
                    return Err(async_graphql::Error::new("INTERNAL_ERROR"));
                };
                Ok(Some(FieldValue::owned_any(json).with_type(concrete)))
            }
        },
    }
}

fn arguments_of(ctx: &async_graphql::dynamic::ResolverContext<'_>) -> Json {
    let mut args = serde_json::Map::new();
    for (name, value) in ctx.args.iter() {
        args.insert(name.to_string(), value.as_value().clone().into_json().unwrap_or(Json::Null));
    }
    Json::Object(args)
}

static NULL: Json = Json::Null;
/// For a request that came in around `prepare_request`; nothing of it is shared for long.
static NO_BATCHES: std::sync::LazyLock<Batcher> = std::sync::LazyLock::new(Batcher::default);

fn object_field<S: Send + Sync + 'static>(
    type_name: &str,
    definition: &FieldDefinition,
    resolver: Option<Resolver<S>>,
    is_root: bool,
    kinds: Arc<HashMap<String, Kind>>,
) -> Field {
    let field_name = definition.name.node.to_string();
    let ty = type_ref(&definition.ty.node);
    let returns = ty.clone();
    let label = format!("{type_name}.{field_name}");
    let mut field = Field::new(field_name.clone(), ty, move |ctx| {
        let resolver = resolver.clone();
        let kinds = kinds.clone();
        let returns = returns.clone();
        let field_name = field_name.clone();
        let label = label.clone();
        FieldFuture::new(async move {
            let parent = ctx.parent_value.downcast_ref::<Json>().unwrap_or(&NULL);
            let json = match resolver {
                Some(resolver) => {
                    let state = ctx.ctx.data::<Arc<S>>()?;
                    let call = Call {
                        state: state.as_ref(),
                        principal: ctx.ctx.data_opt::<Principal>(),
                        parent,
                        args: arguments_of(&ctx),
                        batch: ctx.ctx.data_opt::<Batcher>().unwrap_or(&NO_BATCHES),
                    };
                    resolver.call(call).await.map_err(graphql_error)?
                }
                // A root field nobody wrote yet; a field of any other type is a key of its parent.
                None if is_root => {
                    tracing::error!("{label} has no resolver");
                    return Err(graphql_error(ApiError::internal(anyhow::anyhow!("{label} has no resolver"))));
                }
                None => parent.get(&field_name).cloned().unwrap_or(Json::Null),
            };
            field_value(json, &returns, &kinds)
        })
    });
    if let Some(text) = &definition.description {
        field = field.description(text.node.clone());
    }
    if let Some(reason) = deprecation(&definition.directives) {
        field = field.deprecation(reason.as_deref());
    }
    for argument in &definition.arguments {
        field = field.argument(input_value(&argument.node));
    }
    field
}

fn subscription_field<S: Send + Sync + 'static>(
    definition: &FieldDefinition,
    subscriber: Option<Subscriber<S>>,
    kinds: Arc<HashMap<String, Kind>>,
) -> SubscriptionField {
    let field_name = definition.name.node.to_string();
    let ty = type_ref(&definition.ty.node);
    let returns = ty.clone();
    let mut field = SubscriptionField::new(field_name.clone(), ty, move |ctx| {
        let subscriber = subscriber.clone();
        let kinds = kinds.clone();
        let returns = returns.clone();
        let field_name = field_name.clone();
        SubscriptionFieldFuture::new(async move {
            let Some(subscriber) = subscriber else {
                return Err(graphql_error(ApiError::internal(anyhow::anyhow!("Subscription.{field_name} has no resolver"))));
            };
            let state = ctx.ctx.data::<Arc<S>>()?;
            let call = Call {
                state: state.as_ref(),
                principal: ctx.ctx.data_opt::<Principal>(),
                parent: &NULL,
                args: arguments_of(&ctx),
                batch: ctx.ctx.data_opt::<Batcher>().unwrap_or(&NO_BATCHES),
            };
            let stream = subscriber.call(call).await.map_err(graphql_error)?;
            Ok(stream.map(move |item| {
                let json = item.map_err(graphql_error)?;
                Ok(field_value(json, &returns, &kinds)?.unwrap_or(FieldValue::NULL))
            }))
        })
    });
    if let Some(text) = &definition.description {
        field = field.description(text.node.clone());
    }
    for argument in &definition.arguments {
        field = field.argument(input_value(&argument.node));
    }
    field
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gql::SubscriptionStream;
    use crate::ApiResult;
    use ister_web::Role;
    use serde_json::json;

    const SDL: &str = r#"
        type Query {
            "One movie."
            movieById(id: ID): Movie
            movies(size: Int = 2, sorting: Sorting): [Movie!]!
            search(term: String!): [Result!]!
            secret: String
            old: String @deprecated(reason: "gone")
            unwritten: String
        }
        type Mutation { rename(input: RenameInput!): Movie }
        type Subscription { ticks(count: Int!): Int! }
        type Movie { id: ID! name: String year: Int images: [Image!] sorting: Sorting }
        type Show { id: ID! name: String }
        type Image { path: String! }
        union Result = Movie | Show
        enum Sorting { NAME RELEASE_YEAR }
        input RenameInput { id: ID! name: String! }
    "#;

    struct State {
        prefix: &'static str,
    }

    async fn movie_by_id(call: Call<'_, State>) -> ApiResult<Json> {
        let Some(id) = call.opt::<String>("id")? else { return Ok(Json::Null) };
        if id == "missing" {
            return Err(ApiError::NotFound);
        }
        Ok(json!({"id": id, "name": format!("{}{id}", call.state.prefix), "year": 1999, "imageKey": 7, "sorting": "RELEASE_YEAR"}))
    }

    async fn movies(call: Call<'_, State>) -> ApiResult<Json> {
        let size: usize = call.arg("size")?;
        let sorting: Option<String> = call.opt("sorting")?;
        Ok((0..size).map(|n| json!({"id": n.to_string(), "name": sorting.clone()})).collect())
    }

    async fn images(call: Call<'_, State>) -> ApiResult<Json> {
        let key: i64 = call.parent_field("imageKey")?;
        call.batch
            .load("Movie.images", key, |keys| async move {
                Ok(keys.into_iter().map(|key| (key, json!([{"path": format!("/images/{key}")}]))).collect())
            })
            .await
    }

    async fn search(_: Call<'_, State>) -> ApiResult<Json> {
        Ok(json!([{"__typename": "Show", "id": "s", "name": "A show"}, {"__typename": "Movie", "id": "m", "name": "A movie"}]))
    }

    async fn secret(call: Call<'_, State>) -> ApiResult<Json> {
        call.require_admin()?;
        Ok(json!("42"))
    }

    async fn rename(call: Call<'_, State>) -> ApiResult<Json> {
        #[derive(serde::Deserialize)]
        struct Input {
            id: String,
            name: String,
        }
        let input: Input = call.arg("input")?;
        Ok(json!({"id": input.id, "name": input.name}))
    }

    async fn ticks(call: Call<'_, State>) -> ApiResult<SubscriptionStream> {
        let count: i64 = call.arg("count")?;
        Ok(futures_util::stream::iter((1..=count).map(|n| Ok(json!(n)))).boxed())
    }

    fn engine() -> Engine {
        let mut resolvers = Resolvers::new();
        resolvers
            .query("movieById", movie_by_id)
            .query("movies", movies)
            .query("search", search)
            .query("secret", secret)
            .query("old", secret)
            .mutation("rename", rename)
            .field("Movie", "images", images)
            .subscription("ticks", ticks);
        build(SDL, resolvers, Arc::new(State { prefix: "Movie " })).unwrap()
    }

    async fn run(engine: &Engine, query: &str, principal: Option<Principal>) -> Json {
        let mut request = async_graphql::Request::new(query);
        if let Some(principal) = principal {
            request = request.data(principal);
        }
        serde_json::to_value(engine.schema.execute(request).await).unwrap()
    }

    #[tokio::test]
    async fn fields_come_from_their_resolver_or_from_the_parent() {
        let engine = engine();
        let answer = run(&engine, r#"{ movieById(id: "7") { id name year sorting images { path } } }"#, None).await;
        assert_eq!(
            answer["data"]["movieById"],
            json!({"id": "7", "name": "Movie 7", "year": 1999, "sorting": "RELEASE_YEAR", "images": [{"path": "/images/7"}]})
        );
        assert_eq!(run(&engine, "{ movieById { id } }", None).await["data"]["movieById"], Json::Null);
    }

    #[tokio::test]
    async fn defaults_enums_inputs_and_unions() {
        let engine = engine();
        let answer = run(&engine, "{ movies(sorting: NAME) { id name } }", None).await;
        assert_eq!(answer["data"]["movies"], json!([{"id": "0", "name": "NAME"}, {"id": "1", "name": "NAME"}]));

        let answer = run(&engine, r#"mutation { rename(input: {id: "1", name: "New"}) { name } }"#, None).await;
        assert_eq!(answer["data"]["rename"]["name"], "New");

        let answer =
            run(&engine, r#"{ search(term: "a") { __typename ... on Movie { name } ... on Show { id } } }"#, None).await;
        assert_eq!(
            answer["data"]["search"],
            json!([{"__typename": "Show", "id": "s"}, {"__typename": "Movie", "name": "A movie"}])
        );
    }

    #[tokio::test]
    async fn errors_carry_their_classification() {
        let engine = engine();
        let answer = run(&engine, r#"{ movieById(id: "missing") { id } }"#, None).await;
        assert_eq!(answer["errors"][0]["message"], "Not found");
        assert_eq!(answer["errors"][0]["extensions"]["classification"], "NOT_FOUND");
        assert_eq!(answer["errors"][0]["path"], json!(["movieById"]));

        let anonymous = run(&engine, "{ secret }", None).await;
        assert_eq!(anonymous["errors"][0]["extensions"]["classification"], "UNAUTHORIZED");
        let user = Principal { subject: "u".into(), roles: [Role::User].into(), bearer: true, name: None, email: None };
        assert_eq!(run(&engine, "{ secret }", Some(user)).await["errors"][0]["extensions"]["classification"], "FORBIDDEN");
        let admin = Principal { subject: "a".into(), roles: [Role::Admin].into(), bearer: true, name: None, email: None };
        assert_eq!(run(&engine, "{ secret }", Some(admin)).await["data"]["secret"], "42");
    }

    #[tokio::test]
    async fn the_schema_is_the_sdl_and_knows_what_is_not_written_yet() {
        let engine = engine();
        assert_eq!(engine.unresolved, ["Query.unwritten"]);
        let sdl = engine.schema.sdl();
        assert!(sdl.contains("One movie."));
        assert!(sdl.contains("@deprecated(reason: \"gone\")"));
        let answer = run(&engine, "{ unwritten }", None).await;
        assert_eq!(answer["errors"][0]["extensions"]["classification"], "INTERNAL_ERROR");
    }

    #[tokio::test]
    async fn a_subscription_streams_its_values() {
        let engine = engine();
        let stream = engine.schema.execute_stream(async_graphql::Request::new("subscription { ticks(count: 3) }"));
        let answers: Vec<Json> = stream.map(|response| serde_json::to_value(response).unwrap()).collect().await;
        let ticks: Vec<&Json> = answers.iter().map(|answer| &answer["data"]["ticks"]).collect();
        assert_eq!(ticks, [&json!(1), &json!(2), &json!(3)]);
    }

    #[test]
    fn a_resolver_for_a_field_that_does_not_exist_is_refused() {
        let mut resolvers = Resolvers::new();
        resolvers.query("movieByName", movie_by_id).field("Movie", "poster", images);
        let error = build(SDL, resolvers, Arc::new(State { prefix: "" })).err().unwrap().to_string();
        assert!(error.contains("Movie.poster") && error.contains("Query.movieByName"), "{error}");
    }

    #[test]
    fn the_real_schema_builds() {
        let engine = build(crate::SCHEMA_SDL, Resolvers::<State>::new(), Arc::new(State { prefix: "" })).unwrap();
        assert!(engine.unresolved.iter().any(|field| field == "Query.movieById"));
        assert!(engine.unresolved.iter().any(|field| field.starts_with("Subscription.")));
    }
}
