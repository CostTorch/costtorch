//! Thin HTTP boundaries for independently authenticated SCIM connections.
use super::{
    Scim,
    error::ScimError,
    filter::Filter,
    protocol::{self, GroupInput, ResourceKind, UserInput},
    store,
};
use crate::AppState;
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use uuid::Uuid;
const LIST: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
const SEARCH: &str = "urn:ietf:params:scim:api:messages:2.0:SearchRequest";
const MAX_PAGE: i64 = 100;
const DEADLINE: Duration = Duration::from_secs(10);

pub(super) fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/{connection}/Users", get(users).post(users))
        .route("/{connection}/Users/.search", any(users))
        .route(
            "/{connection}/Users/{id}",
            get(users).put(users).patch(users).delete(users),
        )
        .route("/{connection}/Groups", get(groups).post(groups))
        .route("/{connection}/Groups/.search", any(groups))
        .route(
            "/{connection}/Groups/{id}",
            get(groups).put(groups).patch(groups).delete(groups),
        )
        .route("/{connection}/ServiceProviderConfig", get(discovery))
        .route("/{connection}/Schemas", get(discovery))
        .route("/{connection}/Schemas/{id}", get(discovery))
        .route("/{connection}/ResourceTypes", get(discovery))
        .route("/{connection}/ResourceTypes/{id}", get(discovery))
        .route("/{connection}/Bulk", any(unsupported))
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(not_found)
        .with_state(state)
}
#[derive(Deserialize)]
struct Route {
    connection: String,
    #[serde(default)]
    id: Option<String>,
}
async fn users(
    State(state): State<Arc<AppState>>,
    Path(path): Path<Route>,
    request: Request,
) -> Result<Response, ScimError> {
    dispatch(state, path, request, ResourceKind::User).await
}
async fn groups(
    State(state): State<Arc<AppState>>,
    Path(path): Path<Route>,
    request: Request,
) -> Result<Response, ScimError> {
    dispatch(state, path, request, ResourceKind::Group).await
}
fn configured<'a>(
    state: &'a AppState,
    path: &Route,
    headers: &HeaderMap,
) -> Result<(&'a Scim, &'a super::config::Connection), ScimError> {
    let scim = state.scim.as_deref().ok_or_else(ScimError::not_found)?;
    let connection = scim
        .config
        .connections
        .iter()
        .find(|connection| connection.id == path.connection)
        .ok_or_else(ScimError::unauthorized)?;
    if headers.get_all(header::AUTHORIZATION).iter().count() != 1 {
        return Err(ScimError::unauthorized());
    }
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(ScimError::unauthorized)?;
    let Some((scheme, token)) = authorization.split_once(' ') else {
        return Err(ScimError::unauthorized());
    };
    if !scheme.eq_ignore_ascii_case("Bearer")
        || !(32..=512).contains(&token.len())
        || !token.is_ascii()
        || token
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(ScimError::unauthorized());
    }
    let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    if !bool::from(digest.ct_eq(&connection.token_hash)) {
        return Err(ScimError::unauthorized());
    }
    Ok((scim, connection))
}
fn admit(scim: &Scim) -> Result<tokio::sync::OwnedSemaphorePermit, ScimError> {
    scim.admission
        .clone()
        .try_acquire_owned()
        .map_err(|_| ScimError::unavailable())
}

async fn dispatch(
    state: Arc<AppState>,
    path: Route,
    request: Request,
    kind: ResourceKind,
) -> Result<Response, ScimError> {
    let (scim, connection) = configured(&state, &path, request.headers())?;
    let _permit = admit(scim)?;
    tokio::time::timeout(
        DEADLINE,
        operation(scim, &state, connection, &path, request, kind),
    )
    .await
    .map_err(|_| ScimError::unavailable())?
}
fn response(status: StatusCode, value: Value) -> Response {
    let mut response = (status, Json(value)).into_response();
    let _ = response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/scim+json"),
    );
    let _ = response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
fn resource_response(
    scim: &Scim,
    connection: &str,
    kind: ResourceKind,
    id: Uuid,
    status: StatusCode,
    value: Value,
) -> Result<Response, ScimError> {
    let mut response = response(status, value);
    let location = HeaderValue::from_str(&scim.location(connection, kind, id))
        .map_err(|_| ScimError::unavailable())?;
    let _ = response.headers_mut().insert(header::LOCATION, location);
    Ok(response)
}
async fn body(request: Request) -> Result<Value, ScimError> {
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    if !content_type.eq_ignore_ascii_case("application/scim+json")
        && !content_type.eq_ignore_ascii_case("application/json")
    {
        return Err(ScimError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            None,
            "Use application/scim+json",
        ));
    }
    let bytes = to_bytes(request.into_body(), 128 * 1024)
        .await
        .map_err(|_| {
            ScimError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                None,
                "SCIM request exceeds supported size",
            )
        })?;
    serde_json::from_slice(&bytes).map_err(|_| ScimError::syntax())
}
async fn operation(
    scim: &Scim,
    state: &AppState,
    connection: &super::config::Connection,
    path: &Route,
    request: Request,
    kind: ResourceKind,
) -> Result<Response, ScimError> {
    store::validate_policy(&state.pool, connection, &scim.policy_hash(connection)).await?;
    let axum::extract::Query(query) =
        axum::extract::Query::<ListQuery>::try_from_uri(request.uri())
            .map_err(|_| ScimError::syntax())?;
    let method = request.method().clone();
    let is_search = request.uri().path().ends_with("/.search");
    if is_search {
        if method != Method::POST {
            return Err(ScimError::new(
                StatusCode::METHOD_NOT_ALLOWED,
                None,
                "Search requires POST",
            ));
        }
        let input = protocol::normalize(body(request).await?)?;
        if input.get("schemas") != Some(&json!([SEARCH])) {
            return Err(ScimError::syntax());
        }
        let query: ListQuery = serde_json::from_value(input).map_err(|_| ScimError::syntax())?;
        return list(scim, state, &connection.id, kind, query).await;
    }
    let id = path
        .id
        .as_ref()
        .map(|id| Uuid::parse_str(id).map_err(|_| ScimError::not_found()))
        .transpose()?;
    if method == Method::GET || method == Method::HEAD {
        if let Some(id) = id {
            let mut value = read_resource(scim, &state.pool, &connection.id, kind, id).await?;
            project_query(&mut value, &query)?;
            return resource_response(scim, &connection.id, kind, id, StatusCode::OK, value);
        }
        return list(scim, state, &connection.id, kind, query).await;
    }
    let mut tx = state.pool.begin().await?;
    store::connection_lock(&mut tx, &connection.id).await?;
    store::validate_policy(&mut *tx, connection, &scim.policy_hash(connection)).await?;
    if method == Method::DELETE {
        let id = id.ok_or_else(ScimError::not_found)?;
        match kind {
            ResourceKind::User => {
                let user = store::lock_user(&mut tx, connection, id).await?;
                store::delete_user(&mut tx, user).await?;
            }
            ResourceKind::Group => {
                let _ = store::mutate_group(&mut tx, connection, Some(id), None).await?;
            }
        }
        tx.commit().await?;
        let mut response = StatusCode::NO_CONTENT.into_response();
        let _ = response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return Ok(response);
    }
    let input = body(request).await?;
    let (id, status) = match (kind, method, id) {
        (ResourceKind::User, Method::POST, None) => (
            store::create_user(&mut tx, connection, UserInput::parse(input)?).await?,
            StatusCode::CREATED,
        ),
        (ResourceKind::User, method, Some(id))
            if method == Method::PUT || method == Method::PATCH =>
        {
            let prior = store::lock_user(&mut tx, connection, id).await?;
            let before = prior.attributes();
            let input = if method == Method::PATCH {
                protocol::patch_resource(&before, input, kind)?
            } else {
                replacement(&before, input)?
            };
            store::update_user(&mut tx, connection, prior, UserInput::parse(input)?).await?;
            (id, StatusCode::OK)
        }
        (ResourceKind::Group, Method::POST, None) => (
            store::mutate_group(&mut tx, connection, None, Some(GroupInput::parse(input)?)).await?,
            StatusCode::CREATED,
        ),
        (ResourceKind::Group, method, Some(id))
            if method == Method::PUT || method == Method::PATCH =>
        {
            store::connection_lock(&mut tx, &connection.id).await?;
            let before =
                store::document_transaction(scim, &mut tx, &connection.id, ResourceKind::Group, id)
                    .await?;
            let input = if method == Method::PATCH {
                protocol::patch_resource(&before, input, kind)?
            } else {
                replacement(&before, input)?
            };
            let _ = store::mutate_group(
                &mut tx,
                connection,
                Some(id),
                Some(GroupInput::parse(input)?),
            )
            .await?;
            (id, StatusCode::OK)
        }
        _ => {
            return Err(ScimError::new(
                StatusCode::METHOD_NOT_ALLOWED,
                None,
                "Unsupported operation for this SCIM resource",
            ));
        }
    };
    let mut value = store::document_transaction(scim, &mut tx, &connection.id, kind, id).await?;
    project_query(&mut value, &query)?;
    let response = resource_response(scim, &connection.id, kind, id, status, value)?;
    tx.commit().await?;
    Ok(response)
}
fn replacement(before: &Value, input: Value) -> Result<Value, ScimError> {
    let mut input = protocol::normalize(input)?;
    if input.get("active").is_none() && before.get("active").is_some() {
        input["active"] = before["active"].clone();
    }
    if let Some(prior) = before.get("externalId") {
        if input.get("externalId").is_none() {
            input["externalId"] = prior.clone();
        } else if input.get("externalId") != Some(prior) {
            return Err(ScimError::mutation());
        }
    }
    Ok(input)
}
async fn read_resource(
    scim: &Scim,
    pool: &sqlx::PgPool,
    connection: &str,
    kind: ResourceKind,
    id: Uuid,
) -> Result<Value, ScimError> {
    match kind {
        ResourceKind::User => {
            store::user_document(scim, pool, &store::user(pool, connection, id).await?).await
        }
        ResourceKind::Group => {
            store::group_document(
                scim,
                pool,
                connection,
                &store::group(pool, connection, id).await?,
            )
            .await
        }
    }
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListQuery {
    filter: Option<String>,
    start_index: Option<i64>,
    count: Option<i64>,
    attributes: Option<Projection>,
    excluded_attributes: Option<Projection>,
    sort_by: Option<String>,
    sort_order: Option<String>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Projection {
    Text(String),
    List(Vec<String>),
}
impl Projection {
    fn fields(&self) -> Vec<String> {
        match self {
            Self::Text(text) => text
                .split(',')
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .collect(),
            Self::List(values) => values.clone(),
        }
    }
}
async fn list(
    scim: &Scim,
    state: &AppState,
    connection: &str,
    kind: ResourceKind,
    query: ListQuery,
) -> Result<Response, ScimError> {
    if query.sort_by.is_some() || query.sort_order.is_some() {
        return Err(ScimError::invalid("Sorting is not supported"));
    }
    if query.attributes.is_some() && query.excluded_attributes.is_some() {
        return Err(ScimError::invalid(
            "Use attributes or excludedAttributes, not both",
        ));
    }
    let filter = query.filter.as_deref().map(Filter::parse).transpose()?;
    let start = query.start_index.unwrap_or(1).max(1);
    let count = query.count.unwrap_or(MAX_PAGE).clamp(0, MAX_PAGE);
    let (total, mut resources) = if filter.is_none() {
        let (count_sql, page_sql) = match kind {
            ResourceKind::User => (
                "SELECT count(*) FROM scim_users WHERE connection_id=$1 AND deleted_at IS NULL",
                "SELECT public_id FROM scim_users WHERE connection_id=$1 AND deleted_at IS NULL ORDER BY id LIMIT $2 OFFSET $3",
            ),
            ResourceKind::Group => (
                "SELECT count(*) FROM scim_groups WHERE connection_id=$1 AND deleted_at IS NULL",
                "SELECT public_id FROM scim_groups WHERE connection_id=$1 AND deleted_at IS NULL ORDER BY id LIMIT $2 OFFSET $3",
            ),
        };
        let total: i64 = sqlx::query_scalar(count_sql)
            .bind(connection)
            .fetch_one(&state.pool)
            .await?;
        let ids: Vec<Uuid> = sqlx::query_scalar(page_sql)
            .bind(connection)
            .bind(count)
            .bind(start - 1)
            .fetch_all(&state.pool)
            .await?;
        let mut resources = Vec::new();
        for id in ids {
            resources.push(read_resource(scim, &state.pool, connection, kind, id).await?);
        }
        (total, resources)
    } else if let Some(ids) = lookup_ids(
        &state.pool,
        connection,
        kind,
        filter.as_ref().and_then(Filter::equality_lookup),
    )
    .await?
    {
        let total = i64::try_from(ids.len()).map_err(|_| ScimError::unavailable())?;
        let mut resources = Vec::new();
        for (index, id) in ids.into_iter().enumerate() {
            if i64::try_from(index).map_err(|_| ScimError::unavailable())? + 1 >= start
                && i64::try_from(resources.len()).map_err(|_| ScimError::unavailable())? < count
            {
                resources.push(read_resource(scim, &state.pool, connection, kind, id).await?);
            }
        }
        (total, resources)
    } else {
        let mut total = 0_i64;
        let mut resources = Vec::new();
        let mut cursor = 0_i64;
        let page_sql = match kind {
            ResourceKind::User => {
                "SELECT id,public_id FROM scim_users WHERE connection_id=$1 AND deleted_at IS NULL AND id>$2 ORDER BY id LIMIT 100"
            }
            ResourceKind::Group => {
                "SELECT id,public_id FROM scim_groups WHERE connection_id=$1 AND deleted_at IS NULL AND id>$2 ORDER BY id LIMIT 100"
            }
        };
        loop {
            let rows: Vec<(i64, Uuid)> = sqlx::query_as(page_sql)
                .bind(connection)
                .bind(cursor)
                .fetch_all(&state.pool)
                .await?;
            if rows.is_empty() {
                break;
            }
            for (next, id) in rows {
                cursor = next;
                let value = read_resource(scim, &state.pool, connection, kind, id).await?;
                if filter.as_ref().is_none_or(|filter| filter.matches(&value)) {
                    total = total.checked_add(1).ok_or_else(ScimError::unavailable)?;
                    if total >= start
                        && i64::try_from(resources.len()).map_err(|_| ScimError::unavailable())?
                            < count
                    {
                        resources.push(value);
                    }
                }
            }
        }
        (total, resources)
    };
    let include = query.attributes.as_ref().map(Projection::fields);
    let exclude = query.excluded_attributes.as_ref().map(Projection::fields);
    for value in &mut resources {
        project(value, include.as_deref(), exclude.as_deref())?;
    }
    Ok(response(
        StatusCode::OK,
        json!({"schemas":[LIST],"totalResults":total,"startIndex":start,"itemsPerPage":resources.len(),"Resources":resources}),
    ))
}
async fn lookup_ids(
    pool: &sqlx::PgPool,
    connection: &str,
    kind: ResourceKind,
    equality: Option<(&str, &str)>,
) -> Result<Option<Vec<Uuid>>, ScimError> {
    let Some((attribute, value)) = equality else {
        return Ok(None);
    };
    let (sql, key) = match (kind, attribute) {
        (ResourceKind::User, "username") => (
            "SELECT public_id FROM scim_users WHERE connection_id=$1 AND user_name_key=$2 AND deleted_at IS NULL",
            protocol::username_key(value)?,
        ),
        (ResourceKind::User, "externalid") => (
            "SELECT public_id FROM scim_users WHERE connection_id=$1 AND external_id=$2 AND deleted_at IS NULL",
            value.to_owned(),
        ),
        (ResourceKind::Group, "displayname") => (
            "SELECT public_id FROM scim_groups WHERE connection_id=$1 AND display_name_key=$2 AND deleted_at IS NULL",
            protocol::case_insensitive_key(value)?,
        ),
        (ResourceKind::Group, "externalid") => (
            "SELECT public_id FROM scim_groups WHERE connection_id=$1 AND external_id=$2 AND deleted_at IS NULL",
            value.to_owned(),
        ),
        (kind, "id") => {
            let Ok(id) = Uuid::parse_str(value) else {
                return Ok(Some(Vec::new()));
            };
            // Resource ids are case-exact strings, even though PostgreSQL UUID input accepts other spellings.
            if id.to_string() != value {
                return Ok(Some(Vec::new()));
            }
            let sql = match kind {
                ResourceKind::User => {
                    "SELECT public_id FROM scim_users WHERE connection_id=$1 AND public_id=$2 AND deleted_at IS NULL"
                }
                ResourceKind::Group => {
                    "SELECT public_id FROM scim_groups WHERE connection_id=$1 AND public_id=$2 AND deleted_at IS NULL"
                }
            };
            return Ok(Some(
                sqlx::query_scalar(sql)
                    .bind(connection)
                    .bind(id)
                    .fetch_all(pool)
                    .await?,
            ));
        }
        _ => return Ok(None),
    };
    Ok(Some(
        sqlx::query_scalar(sql)
            .bind(connection)
            .bind(key)
            .fetch_all(pool)
            .await?,
    ))
}

fn project(
    value: &mut Value,
    include: Option<&[String]>,
    exclude: Option<&[String]>,
) -> Result<(), ScimError> {
    if include.is_some_and(|fields| fields.len() > 100)
        || exclude.is_some_and(|fields| fields.len() > 100)
    {
        return Err(ScimError::invalid("Too many projected attributes"));
    }
    if let Some(fields) = include {
        let mut selected = json!({});
        for always in ["id", "schemas"] {
            if let Some(value) = value.get(always) {
                selected[always] = value.clone();
            }
        }
        for field in fields {
            let path = projection_path(field)?;
            if let Some(fragment) = select_fields(value, &path) {
                merge_projection(&mut selected, fragment);
            }
        }
        *value = selected;
    }
    if let Some(fields) = exclude {
        for field in fields {
            let path = projection_path(field)?;
            if path
                .first()
                .is_some_and(|root| matches!(root.as_str(), "id" | "schemas"))
            {
                continue;
            }
            exclude_fields(value, &path);
        }
    }
    Ok(())
}
fn projection_path(field: &str) -> Result<Vec<String>, ScimError> {
    let mut field = field;
    for schema in [protocol::USER_SCHEMA, protocol::GROUP_SCHEMA] {
        let prefix = format!("{schema}:");
        if field
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
        {
            field = &field[prefix.len()..];
            break;
        }
    }
    let fields = field
        .split('.')
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    if field.len() > 2048
        || fields.iter().any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'$'))
        })
    {
        return Err(ScimError::path());
    }
    Ok(fields)
}
fn select_fields(value: &Value, path: &[String]) -> Option<Value> {
    if path.is_empty() {
        return Some(value.clone());
    }
    if let Value::Array(values) = value {
        return Some(Value::Array(
            values
                .iter()
                .map(|value| select_fields(value, path).unwrap_or_else(|| json!({})))
                .collect(),
        ));
    }
    let object = value.as_object()?;
    let (name, value) = object
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&path[0]))?;
    let nested = select_fields(value, &path[1..])?;
    let mut object = serde_json::Map::new();
    let _ = object.insert(name.clone(), nested);
    Some(Value::Object(object))
}
fn merge_projection(target: &mut Value, incoming: Value) {
    match (target, incoming) {
        (Value::Object(target), Value::Object(incoming)) => {
            for (key, value) in incoming {
                if let Some(target) = target.get_mut(&key) {
                    merge_projection(target, value);
                } else {
                    let _ = target.insert(key, value);
                }
            }
        }
        (Value::Array(target), Value::Array(incoming)) => {
            for (target, value) in target.iter_mut().zip(incoming) {
                merge_projection(target, value);
            }
        }
        (target, incoming) => *target = incoming,
    }
}
fn exclude_fields(value: &mut Value, path: &[String]) {
    if let Value::Array(values) = value {
        for value in values {
            exclude_fields(value, path);
        }
        return;
    }
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let Some(key) = object
        .keys()
        .find(|key| key.eq_ignore_ascii_case(&path[0]))
        .cloned()
    else {
        return;
    };
    if path.len() == 1 {
        let _ = object.remove(&key);
    } else if let Some(value) = object.get_mut(&key) {
        exclude_fields(value, &path[1..]);
    }
}
fn project_query(value: &mut Value, query: &ListQuery) -> Result<(), ScimError> {
    if query.attributes.is_some() && query.excluded_attributes.is_some() {
        return Err(ScimError::invalid(
            "Use attributes or excludedAttributes, not both",
        ));
    }
    let include = query.attributes.as_ref().map(Projection::fields);
    let exclude = query.excluded_attributes.as_ref().map(Projection::fields);
    project(value, include.as_deref(), exclude.as_deref())
}

async fn discovery(
    State(state): State<Arc<AppState>>,
    Path(path): Path<Route>,
    request: Request,
) -> Result<Response, ScimError> {
    let pool = state.pool.clone();
    let (scim, connection) = configured(&state, &path, request.headers())?;
    let _permit = admit(scim)?;
    tokio::time::timeout(DEADLINE, async move {
        store::validate_policy(&pool, connection, &scim.policy_hash(connection)).await?;
        discovery_response(scim, path, &request)
    })
    .await
    .map_err(|_| ScimError::unavailable())?
}
fn discovery_response(scim: &Scim, path: Route, request: &Request) -> Result<Response, ScimError> {
    let endpoint = request
        .uri()
        .path()
        .split('/')
        .find(|part| matches!(*part, "Schemas" | "ResourceTypes" | "ServiceProviderConfig"))
        .ok_or_else(ScimError::not_found)?;
    if endpoint == "ServiceProviderConfig" {
        return Ok(response(
            StatusCode::OK,
            json!({"schemas":["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],"patch":{"supported":true},"bulk":{"supported":false,"maxOperations":0,"maxPayloadSize":0},"filter":{"supported":true,"maxResults":MAX_PAGE},"changePassword":{"supported":false},"sort":{"supported":false},"etag":{"supported":false},"authenticationSchemes":[{"type":"oauthbearertoken","name":"Dedicated SCIM bearer","description":"Operator-provisioned connection-scoped bearer credential","specUri":"https://www.rfc-editor.org/rfc/rfc6750"}],"meta":{"resourceType":"ServiceProviderConfig","location":format!("{}/scim/v2/{}/ServiceProviderConfig",scim.origin(),path.connection)}}),
        ));
    }
    let resources = if endpoint == "ResourceTypes" {
        vec![
            resource_type(ResourceKind::User),
            resource_type(ResourceKind::Group),
        ]
    } else {
        vec![schema(ResourceKind::User), schema(ResourceKind::Group)]
    };
    if let Some(id) = path.id {
        let value = resources
            .into_iter()
            .find(|resource| resource["id"].as_str() == Some(&id))
            .ok_or_else(ScimError::not_found)?;
        return Ok(response(StatusCode::OK, value));
    }
    Ok(response(
        StatusCode::OK,
        json!({"schemas":[LIST],"totalResults":resources.len(),"startIndex":1,"itemsPerPage":resources.len(),"Resources":resources}),
    ))
}
fn resource_type(kind: ResourceKind) -> Value {
    let name = match kind {
        ResourceKind::User => "User",
        ResourceKind::Group => "Group",
    };
    json!({"schemas":["urn:ietf:params:scim:schemas:core:2.0:ResourceType"],"id":name,"name":name,"endpoint":format!("/{name}s"),"schema":kind.schema(),"schemaExtensions":[]})
}
fn attribute(
    name: &str,
    kind: &str,
    multi: bool,
    required: bool,
    mutability: &str,
    exact: bool,
) -> Value {
    json!({"name":name,"type":kind,"multiValued":multi,"required":required,"mutability":mutability,"returned":"default","caseExact":exact,"uniqueness":"none"})
}
fn schema(kind: ResourceKind) -> Value {
    let mut external = attribute(
        "externalId",
        "string",
        false,
        kind == ResourceKind::User,
        "immutable",
        true,
    );
    external["uniqueness"] = json!("server");
    let mut attributes = vec![external];
    match kind {
        ResourceKind::User => {
            let mut username = attribute("userName", "string", false, true, "readWrite", false);
            username["uniqueness"] = json!("server");
            attributes.push(username);
            attributes.push(attribute(
                "active",
                "boolean",
                false,
                false,
                "readWrite",
                false,
            ));
            let string = |name| attribute(name, "string", false, false, "readWrite", false);
            attributes.extend(protocol::PROFILE_FIELDS.map(string));
            let mut name = attribute("name", "complex", false, false, "readWrite", false);
            name["subAttributes"] = json!(protocol::NAME_FIELDS.map(string));
            attributes.push(name);
            let mut emails = attribute("emails", "complex", true, false, "readWrite", false);
            let mut fields = Vec::from(protocol::EMAIL_FIELDS.map(string));
            fields.push(attribute(
                "primary",
                "boolean",
                false,
                false,
                "readWrite",
                false,
            ));
            emails["subAttributes"] = Value::Array(fields);
            attributes.push(emails);
            let mut groups = attribute("groups", "complex", true, false, "readOnly", false);
            groups["subAttributes"] = json!([
                attribute("value", "string", false, true, "readOnly", true),
                attribute("display", "string", false, false, "readOnly", false),
                attribute("$ref", "reference", false, false, "readOnly", true)
            ]);
            attributes.push(groups);
        }
        ResourceKind::Group => {
            attributes.push(attribute(
                "displayName",
                "string",
                false,
                true,
                "readWrite",
                false,
            ));
            let mut members = attribute("members", "complex", true, false, "readWrite", false);
            members["subAttributes"] = json!([
                attribute("value", "string", false, true, "immutable", true),
                attribute("display", "string", false, false, "readOnly", false),
                attribute("type", "string", false, false, "immutable", false),
                attribute("$ref", "reference", false, false, "immutable", true)
            ]);
            attributes.push(members);
        }
    }
    json!({"schemas":["urn:ietf:params:scim:schemas:core:2.0:Schema"],"id":kind.schema(),"name":match kind{ResourceKind::User=>"User",ResourceKind::Group=>"Group"},"attributes":attributes})
}
async fn unsupported(
    State(state): State<Arc<AppState>>,
    Path(path): Path<Route>,
    request: Request,
) -> Result<Response, ScimError> {
    let (scim, connection) = configured(&state, &path, request.headers())?;
    let _permit = admit(scim)?;
    tokio::time::timeout(
        DEADLINE,
        store::validate_policy(&state.pool, connection, &scim.policy_hash(connection)),
    )
    .await
    .map_err(|_| ScimError::unavailable())??;
    Err(ScimError::new(
        StatusCode::NOT_IMPLEMENTED,
        None,
        "SCIM Bulk is not supported",
    ))
}

async fn method_not_allowed() -> ScimError {
    ScimError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        None,
        "Unsupported SCIM HTTP method",
    )
}
async fn not_found() -> ScimError {
    ScimError::not_found()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projections_select_and_exclude_complex_subattributes_without_removing_ids() {
        let source = json!({"schemas":[protocol::USER_SCHEMA],"id":"resource","name":{"givenName":"One","familyName":"Two"},"emails":[{"value":"one@example.test","type":"work"}],"externalId":"stable"});
        let mut included = source.clone();
        project(
            &mut included,
            Some(&["name.givenName".into(), "emails.value".into()]),
            None,
        )
        .unwrap();
        assert_eq!(included["name"], json!({"givenName":"One"}));
        assert_eq!(included["emails"], json!([{"value":"one@example.test"}]));
        assert_eq!(included["id"], "resource");
        assert!(included.get("externalId").is_none());
        let mut excluded = source;
        project(
            &mut excluded,
            None,
            Some(&["emails.value".into(), "id".into()]),
        )
        .unwrap();
        assert_eq!(excluded["emails"], json!([{"type":"work"}]));
        assert_eq!(excluded["id"], "resource");
    }
    #[test]
    fn omitting_active_from_replacement_does_not_implicitly_reactivate() {
        let before = json!({"schemas":[protocol::USER_SCHEMA],"externalId":"stable","userName":"one","active":false});
        let after = replacement(
            &before,
            json!({"schemas":[protocol::USER_SCHEMA],"userName":"changed"}),
        )
        .unwrap();
        assert_eq!(after["active"], false);
    }
    #[test]
    fn null_active_replacement_cannot_implicitly_reactivate() {
        let before = json!({"schemas":[protocol::USER_SCHEMA],"externalId":"stable","userName":"one","active":false});
        let after = replacement(&before, json!({"schemas":[protocol::USER_SCHEMA],"userName":"one","externalId":"stable","active":null})).unwrap();
        assert!(UserInput::parse(after).is_err());
    }
}
