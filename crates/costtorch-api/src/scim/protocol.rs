//! Validated SCIM resources and atomic patch operations.
use super::{error::ScimError, filter::Filter};
use precis_profiles::{
    UsernameCaseMapped,
    precis_core::profile::{PrecisFastInvocation, Rules},
};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

pub(super) const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
pub(super) const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
pub(super) const PATCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

// Keep discovery, normalization, PATCH and persistence on the same allowlists.
pub(super) const PROFILE_FIELDS: [&str; 8] = [
    "displayName",
    "nickName",
    "title",
    "userType",
    "preferredLanguage",
    "locale",
    "timezone",
    "profileUrl",
];
pub(super) const NAME_FIELDS: [&str; 6] = [
    "formatted",
    "familyName",
    "givenName",
    "middleName",
    "honorificPrefix",
    "honorificSuffix",
];
pub(super) const EMAIL_FIELDS: [&str; 3] = ["value", "type", "display"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResourceKind {
    User,
    Group,
}
impl ResourceKind {
    pub(super) const fn schema(self) -> &'static str {
        match self {
            Self::User => USER_SCHEMA,
            Self::Group => GROUP_SCHEMA,
        }
    }
}

#[derive(Debug)]
pub(super) struct UserInput {
    pub(super) external_id: String,
    pub(super) user_name: String,
    pub(super) user_name_key: String,
    pub(super) active: bool,
    pub(super) profile: Value,
}
impl UserInput {
    pub(super) fn parse(input: Value) -> Result<Self, ScimError> {
        let input = normalize(input)?;
        validate_schema(&input, USER_SCHEMA)?;
        let external_id = required_string(&input, "externalId", 1024)?;
        let user_name = required_string(&input, "userName", 255)?;
        let user_name_key = username_key(&user_name)?;
        let active = match input.get("active") {
            None => true,
            Some(Value::Bool(value)) => *value,
            _ => return Err(ScimError::invalid("active must be a boolean")),
        };
        let mut profile = string_fields(&input, &PROFILE_FIELDS, 1024)?;
        if let Some(name) = input.get("name").filter(|value| !value.is_null()) {
            if !name.is_object() {
                return Err(ScimError::invalid("name must be a complex attribute"));
            }
            let output = string_fields(name, &NAME_FIELDS, 255)?;
            if !output.is_empty() {
                let _ = profile.insert("name".into(), Value::Object(output));
            }
        }
        if let Some(emails) = input.get("emails").filter(|value| !value.is_null()) {
            let values = emails
                .as_array()
                .filter(|values| values.len() <= 100)
                .ok_or_else(|| ScimError::invalid("emails must be a bounded array"))?;
            let mut output = Vec::new();
            let mut primaries = 0;
            for email in values {
                if !email.is_object() {
                    return Err(ScimError::invalid("emails must contain complex values"));
                }
                let mut record = string_fields(email, &EMAIL_FIELDS, 1024)?;
                if let Some(primary) = email.get("primary").filter(|value| !value.is_null()) {
                    let value = primary
                        .as_bool()
                        .ok_or_else(|| ScimError::invalid("email primary must be a boolean"))?;
                    primaries += usize::from(value);
                    let _ = record.insert("primary".into(), json!(value));
                }
                if !record.is_empty() {
                    output.push(Value::Object(record));
                }
            }
            if primaries > 1 {
                return Err(ScimError::invalid("At most one email may be primary"));
            }
            if !output.is_empty() {
                let _ = profile.insert("emails".into(), Value::Array(output));
            }
        }
        // Passwords, client-supplied identifiers, groups, and unsupported attributes
        // are deliberately not persisted. Groups are computed from Group resources.
        Ok(Self {
            external_id,
            user_name,
            user_name_key,
            active,
            profile: Value::Object(profile),
        })
    }
    pub(super) fn document(&self) -> Value {
        let mut value = self.profile.clone();
        value["schemas"] = json!([USER_SCHEMA]);
        value["externalId"] = json!(self.external_id);
        value["userName"] = json!(self.user_name);
        value["active"] = json!(self.active);
        value
    }
}

#[derive(Debug)]
pub(super) struct GroupInput {
    pub(super) external_id: Option<String>,
    pub(super) display_name: String,
    pub(super) display_name_key: String,
    pub(super) members: Vec<Uuid>,
}
impl GroupInput {
    pub(super) fn parse(input: Value) -> Result<Self, ScimError> {
        let input = normalize(input)?;
        validate_schema(&input, GROUP_SCHEMA)?;
        let display_name = required_string(&input, "displayName", 255)?;
        let display_name_key = case_insensitive_key(&display_name)?;
        let external_id = input
            .get("externalId")
            .filter(|value| !value.is_null())
            .map(|value| validate_string(value, 1024, true).map(str::to_owned))
            .transpose()?;
        let mut members = BTreeSet::new();
        if let Some(values) = input.get("members").filter(|value| !value.is_null()) {
            let values = values
                .as_array()
                .filter(|values| values.len() <= 1000)
                .ok_or_else(|| ScimError::invalid("members must be a bounded array"))?;
            for value in values {
                if value.get("type").is_some_and(|value| {
                    value
                        .as_str()
                        .is_none_or(|value| !value.eq_ignore_ascii_case("User"))
                }) {
                    return Err(ScimError::invalid("Only User group members are supported"));
                }
                let id = value
                    .get("value")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                    .ok_or_else(|| ScimError::invalid("A member requires a User resource id"))?;
                let _ = members.insert(id);
            }
        }
        Ok(Self {
            external_id,
            display_name,
            display_name_key,
            members: members.into_iter().collect(),
        })
    }
    pub(super) fn document(&self) -> Value {
        let mut value = json!({"schemas":[GROUP_SCHEMA],"displayName":self.display_name,"members":self.members.iter().map(|id| json!({"value":id.to_string(),"type":"User"})).collect::<Vec<_>>()});
        if let Some(external_id) = &self.external_id {
            value["externalId"] = json!(external_id);
        }
        value
    }
}

pub(super) fn normalize(input: Value) -> Result<Value, ScimError> {
    match input {
        Value::Object(object) => {
            let mut output = Map::new();
            let mut keys = BTreeSet::new();
            for (key, value) in object {
                if !keys.insert(key.to_ascii_lowercase()) {
                    return Err(ScimError::syntax());
                }
                let _ = output.insert(canonical(&key).to_owned(), normalize(value)?);
            }
            Ok(Value::Object(output))
        }
        Value::Array(values) => values
            .into_iter()
            .map(normalize)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        value => Ok(value),
    }
}
fn canonical(value: &str) -> &str {
    for key in [
        "schemas",
        "userName",
        "externalId",
        "active",
        "name",
        "emails",
        "primary",
        "members",
        "id",
        "meta",
        "groups",
        "password",
        "Operations",
        "op",
        "path",
    ]
    .into_iter()
    .chain(PROFILE_FIELDS)
    .chain(NAME_FIELDS)
    .chain(EMAIL_FIELDS)
    {
        if key.eq_ignore_ascii_case(value) {
            return key;
        }
    }
    value
}
fn validate_schema(value: &Value, schema: &str) -> Result<(), ScimError> {
    let schemas = value
        .get("schemas")
        .and_then(Value::as_array)
        .ok_or_else(ScimError::syntax)?;
    if schemas.len() != 1
        || !schemas[0]
            .as_str()
            .is_some_and(|value| value.eq_ignore_ascii_case(schema))
    {
        return Err(ScimError::invalid(
            "The resource must declare the supported SCIM schema",
        ));
    }
    Ok(())
}

/// Prepare the shared, case-mapped PRECIS key for username comparison and uniqueness.
pub(super) fn username_key(value: &str) -> Result<String, ScimError> {
    let key = UsernameCaseMapped::enforce(value)
        .map_err(|_| ScimError::invalid("userName does not satisfy the PRECIS username profile"))?
        .into_owned();
    if key.is_empty() || key.len() > 1024 {
        return Err(ScimError::invalid(
            "userName exceeds the supported comparison-key length",
        ));
    }
    Ok(key)
}

/// Compare other case-insensitive strings using case mapping and NFC, preserving whitespace.
pub(super) fn case_insensitive_key(value: &str) -> Result<String, ScimError> {
    let key = UsernameCaseMapped::new()
        .normalization_rule(value.to_lowercase())
        .map_err(|_| ScimError::invalid("The string cannot be normalized for comparison"))?
        .into_owned();
    Ok(key)
}
fn required_string(input: &Value, key: &str, limit: usize) -> Result<String, ScimError> {
    let value = input
        .get(key)
        .ok_or_else(|| ScimError::invalid("A required SCIM attribute is missing"))?;
    validate_string(value, limit, true).map(str::to_owned)
}

fn string_fields(
    input: &Value,
    fields: &[&str],
    limit: usize,
) -> Result<Map<String, Value>, ScimError> {
    let mut output = Map::new();
    for &name in fields {
        if let Some(value) = input.get(name).filter(|value| !value.is_null()) {
            let _ = validate_string(value, limit, false)?;
            let _ = output.insert(name.into(), value.clone());
        }
    }
    Ok(output)
}

fn validate_string(value: &Value, limit: usize, nonempty: bool) -> Result<&str, ScimError> {
    let Some(value) = value.as_str() else {
        return Err(ScimError::invalid("The attribute must be a string"));
    };
    if value.len() > limit
        || value.chars().any(char::is_control)
        || (nonempty && value.trim().is_empty())
    {
        return Err(ScimError::invalid(
            "The attribute exceeds supported length or contains an invalid value",
        ));
    }
    Ok(value)
}

/// Apply all operations to an owned copy, validating before any durable write.
pub(super) fn patch_resource(
    before: &Value,
    document: Value,
    kind: ResourceKind,
) -> Result<Value, ScimError> {
    let document = normalize(document)?;
    validate_schema(&document, PATCH_SCHEMA)?;
    let operations = document
        .get("Operations")
        .and_then(Value::as_array)
        .filter(|ops| !ops.is_empty() && ops.len() <= 100)
        .ok_or_else(ScimError::syntax)?;
    let mut after = normalize(before.clone())?;
    for operation in operations {
        let op = operation
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(ScimError::syntax)?
            .to_ascii_lowercase();
        if !matches!(op.as_str(), "add" | "remove" | "replace") {
            return Err(ScimError::syntax());
        }
        let value = operation.get("value");
        if op != "remove" && value.is_none() {
            return Err(ScimError::syntax());
        }
        if let Some(path) = operation.get("path") {
            let path = path
                .as_str()
                .filter(|value| value.len() <= 2048)
                .ok_or_else(ScimError::path)?;
            patch_attribute(&mut after, path, &op, value, kind)?;
        } else {
            if op == "remove" {
                return Err(ScimError::no_target());
            }
            let object = value
                .and_then(Value::as_object)
                .ok_or_else(ScimError::syntax)?;
            for (path, value) in object {
                patch_attribute(&mut after, path, &op, Some(value), kind)?;
            }
        }
    }
    if before.get("externalId").is_some() && after.get("externalId") != before.get("externalId") {
        return Err(ScimError::mutation());
    }
    match kind {
        ResourceKind::User => UserInput::parse(after).map(|input| input.document()),
        ResourceKind::Group => GroupInput::parse(after).map(|input| input.document()),
    }
}
fn patch_attribute(
    after: &mut Value,
    path: &str,
    op: &str,
    value: Option<&Value>,
    kind: ResourceKind,
) -> Result<(), ScimError> {
    let prefix = format!("{}:", kind.schema());
    let path = if path
        .get(..prefix.len())
        .is_some_and(|value| value.eq_ignore_ascii_case(&prefix))
    {
        &path[prefix.len()..]
    } else {
        path
    };
    let root_end = path.find(['.', '[']).unwrap_or(path.len());
    let root = canonical(&path[..root_end]);
    if matches!(root, "id" | "meta" | "groups" | "schemas") {
        return Err(ScimError::mutation());
    }
    if root == "externalId" {
        if root_end != path.len() {
            return Err(ScimError::path());
        }
        if let Some(prior) = after.get("externalId") {
            if op == "remove" || value != Some(prior) {
                return Err(ScimError::mutation());
            }
        } else if kind == ResourceKind::Group && op != "remove" {
            return update_value(after, root, op, value);
        } else {
            return Err(ScimError::mutation());
        }
        return Ok(());
    }
    let allowed = match kind {
        ResourceKind::User => {
            PROFILE_FIELDS.contains(&root)
                || matches!(root, "userName" | "active" | "name" | "emails" | "password")
        }
        ResourceKind::Group => ["displayName", "members"].contains(&root),
    };
    if !allowed {
        return Err(ScimError::path());
    }
    if root == "password" {
        return Err(ScimError::mutation());
    }
    if op == "remove"
        && (root == "userName" || kind == ResourceKind::Group && root == "displayName")
    {
        return Err(ScimError::mutation());
    }
    if root == "active" && (op == "remove" || value.is_some_and(Value::is_null)) {
        return Err(ScimError::invalid("active cannot be unassigned by PATCH"));
    }
    let suffix = &path[root_end..];
    if suffix.starts_with('[') {
        return patch_selector(after, root, suffix, op, value);
    }
    if let Some(sub) = suffix.strip_prefix('.') {
        let sub = canonical(sub);
        if root != "name" || !NAME_FIELDS.contains(&sub) {
            return Err(ScimError::path());
        }
        if after.get(root).is_none() {
            after[root] = json!({});
        }
        return update_value(
            after.get_mut(root).ok_or_else(ScimError::path)?,
            sub,
            op,
            value,
        );
    }
    if !suffix.is_empty() {
        return Err(ScimError::path());
    }
    if op == "add" && matches!(root, "members" | "emails") {
        let incoming = value
            .and_then(Value::as_array)
            .ok_or_else(ScimError::syntax)?;
        if after.get(root).is_none() {
            after[root] = json!([]);
        }
        let existing = after[root].as_array_mut().ok_or_else(ScimError::syntax)?;
        for item in incoming {
            let mut prior = None;
            for (index, record) in existing.iter().enumerate() {
                if (root == "members" && record.get("value") == item.get("value"))
                    || (root == "emails" && same_email(record, item)?)
                {
                    prior = Some(index);
                    break;
                }
            }
            if root == "emails" && item.get("primary").and_then(Value::as_bool) == Some(true) {
                unset_other_primaries(existing, prior);
            }
            if let Some(index) = prior {
                if root == "emails" {
                    merge_complex(&mut existing[index], item)?;
                }
            } else {
                existing.push(item.clone());
            }
        }
        return Ok(());
    }
    if root == "name" && op != "remove" && value.is_some_and(Value::is_object) {
        if after.get(root).is_none() {
            after[root] = json!({});
        }
        return merge_complex(&mut after[root], value.ok_or_else(ScimError::syntax)?);
    }
    update_value(after, root, op, value)
}

fn merge_complex(target: &mut Value, incoming: &Value) -> Result<(), ScimError> {
    let incoming = incoming.as_object().ok_or_else(ScimError::syntax)?;
    for (key, value) in incoming {
        update_value(target, key, "replace", Some(value))?;
    }
    Ok(())
}

fn same_email(prior: &Value, incoming: &Value) -> Result<bool, ScimError> {
    for name in ["value", "type"] {
        match (prior.get(name), incoming.get(name)) {
            (None, None) => {}
            (Some(Value::String(left)), Some(Value::String(right))) => {
                if case_insensitive_key(left)? != case_insensitive_key(right)? {
                    return Ok(false);
                }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

fn unset_other_primaries(values: &mut [Value], selected: Option<usize>) {
    for (index, item) in values.iter_mut().enumerate() {
        if Some(index) != selected && item.get("primary").and_then(Value::as_bool) == Some(true) {
            item["primary"] = json!(false);
        }
    }
}
fn update_value(
    target: &mut Value,
    key: &str,
    op: &str,
    value: Option<&Value>,
) -> Result<(), ScimError> {
    let object = target.as_object_mut().ok_or_else(ScimError::syntax)?;
    if op == "remove" {
        if object.remove(key).is_none() {
            return Err(ScimError::no_target());
        }
    } else if value.is_some_and(Value::is_null) {
        let _ = object.remove(key);
    } else {
        let _ = object.insert(
            key.to_owned(),
            value.cloned().ok_or_else(ScimError::syntax)?,
        );
    }
    Ok(())
}
fn patch_selector(
    after: &mut Value,
    root: &str,
    suffix: &str,
    op: &str,
    value: Option<&Value>,
) -> Result<(), ScimError> {
    if !matches!(root, "members" | "emails") {
        return Err(ScimError::path());
    }
    let close = suffix.rfind(']').ok_or_else(ScimError::path)?;
    let selection = &suffix[1..close];
    let filter = Filter::parse_value_filter(selection, root)?;
    let sub = &suffix[close + 1..];
    if root == "members" && !sub.is_empty() {
        return Err(ScimError::mutation());
    }
    let sub = if sub.is_empty() {
        None
    } else {
        Some(canonical(
            sub.strip_prefix('.').ok_or_else(ScimError::path)?,
        ))
    };
    if sub.is_some_and(|sub| sub != "primary" && !EMAIL_FIELDS.contains(&sub)) {
        return Err(ScimError::path());
    }
    let Some(values) = after.get_mut(root).and_then(Value::as_array_mut) else {
        if root == "members" && op == "remove" {
            return Ok(());
        }
        return Err(ScimError::no_target());
    };
    let matching = values
        .iter()
        .enumerate()
        .filter_map(|(index, item)| filter.matches(item).then_some(index))
        .collect::<Vec<_>>();
    if matching.is_empty() {
        if root == "members" && op == "remove" {
            return Ok(());
        }
        return Err(ScimError::no_target());
    }
    if op == "remove" && sub.is_none() {
        values.retain(|item| !filter.matches(item));
        return Ok(());
    }
    let sets_primary = root == "emails"
        && op != "remove"
        && match sub {
            Some("primary") => value.and_then(Value::as_bool) == Some(true),
            None => {
                value
                    .and_then(|value| value.get("primary"))
                    .and_then(Value::as_bool)
                    == Some(true)
            }
            _ => false,
        };
    if sets_primary {
        if matching.len() != 1 {
            return Err(ScimError::invalid("At most one email may be primary"));
        }
        unset_other_primaries(values, matching.first().copied());
    }
    for index in matching {
        let item = &mut values[index];
        if let Some(sub) = sub {
            update_value(item, sub, op, value)?;
        } else if root == "emails" {
            merge_complex(item, value.ok_or_else(ScimError::syntax)?)?;
        } else {
            *item = value.cloned().ok_or_else(ScimError::syntax)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user() -> Value {
        json!({"schemas":[USER_SCHEMA],"userName":"person","externalId":"stable","active":true,"name":{"givenName":"Old","familyName":"Preserved"}})
    }
    fn patch(before: &Value, operations: Value, kind: ResourceKind) -> Result<Value, ScimError> {
        let mut document = json!({"schemas":[PATCH_SCHEMA]});
        document["Operations"] = operations;
        patch_resource(before, document, kind)
    }

    #[test]
    fn patch_complex_add_and_replace_preserve_unspecified_sub_attributes() {
        for op in ["add", "replace"] {
            let result = patch(
                &user(),
                json!([{"op":op,"path":"name","value":{"givenName":"New"}}]),
                ResourceKind::User,
            )
            .unwrap();
            assert_eq!(
                result["name"],
                json!({"givenName":"New","familyName":"Preserved"})
            );
            let result = patch(
                &user(),
                json!([{"op":op,"value":{"name":{"givenName":"New"}}}]),
                ResourceKind::User,
            )
            .unwrap();
            assert_eq!(result["name"]["familyName"], "Preserved");
        }
    }

    #[test]
    fn optional_null_values_clear_profile_attributes() {
        let mut before = user();
        before["displayName"] = json!("Old");
        before["emails"] = json!([{"value":"old@example.test","type":"work"}]);
        let result = patch(
            &before,
            json!([{"op":"replace","value":{"displayName":null,"name":null,"emails":null}}]),
            ResourceKind::User,
        )
        .unwrap();
        for key in ["displayName", "name", "emails"] {
            assert!(result.get(key).is_none(), "{key}");
        }
        let parsed = UserInput::parse(json!({"schemas":[USER_SCHEMA],"userName":"person","externalId":"stable","displayName":null,"name":{"givenName":null},"emails":null})).unwrap();
        assert!(parsed.profile.get("displayName").is_none());
        assert!(parsed.profile.get("name").is_none());
        assert!(parsed.profile.get("emails").is_none());
    }

    #[test]
    fn inactive_user_cannot_reactivate_by_unassigning_active() {
        let mut before = user();
        before["active"] = json!(false);
        for operation in [
            json!({"op":"remove","path":"active"}),
            json!({"op":"replace","path":"active","value":null}),
        ] {
            assert!(patch(&before, json!([operation]), ResourceKind::User).is_err());
            assert_eq!(before["active"], false);
        }
        assert_eq!(
            patch(
                &before,
                json!([{"op":"replace","path":"active","value":true}]),
                ResourceKind::User
            )
            .unwrap()["active"],
            true
        );
    }

    #[test]
    fn immutable_group_external_id_can_be_assigned_once() {
        let before = json!({"schemas":[GROUP_SCHEMA],"displayName":"Editors","members":[]});
        for op in ["add", "replace"] {
            let result = patch(
                &before,
                json!([{"op":op,"path":"externalId","value":"stable-group"}]),
                ResourceKind::Group,
            )
            .unwrap();
            assert_eq!(result["externalId"], "stable-group");
            assert_eq!(
                patch(
                    &result,
                    json!([{"op":op,"path":"externalId","value":"changed"}]),
                    ResourceKind::Group
                )
                .unwrap_err()
                .scim_type(),
                Some("mutability")
            );
        }
    }

    #[test]
    fn remove_absent_member_is_idempotent_and_required_removal_is_mutability() {
        let before = json!({"schemas":[GROUP_SCHEMA],"displayName":"Editors","members":[]});
        assert_eq!(
            patch(
                &before,
                json!([{"op":"remove","path":"members[value eq \"missing\"]"}]),
                ResourceKind::Group
            )
            .unwrap()["members"],
            json!([])
        );
        assert_eq!(
            patch(
                &before,
                json!([{"op":"remove","path":"displayName"}]),
                ResourceKind::Group
            )
            .unwrap_err()
            .scim_type(),
            Some("mutability")
        );
        assert_eq!(
            patch(
                &user(),
                json!([{"op":"remove","path":"userName"}]),
                ResourceKind::User
            )
            .unwrap_err()
            .scim_type(),
            Some("mutability")
        );
        assert_eq!(
            patch(&user(), json!([{"op":"remove"}]), ResourceKind::User)
                .unwrap_err()
                .scim_type(),
            Some("noTarget")
        );
    }

    #[test]
    fn fully_qualified_patch_paths_are_case_insensitive() {
        let result = patch(&user(),json!([{"op":"replace","path":"URN:IETF:PARAMS:SCIM:SCHEMAS:CORE:2.0:USER:NAME.GIVENNAME","value":"New"}]),ResourceKind::User).unwrap();
        assert_eq!(result["name"]["givenName"], "New");
    }

    #[test]
    fn filtered_email_patch_preserves_complex_fields_and_moves_primary() {
        let mut before = user();
        before["emails"] = json!([{"value":"home@example.test","type":"home","primary":true},{"value":"work@example.test","type":"work","primary":false}]);
        let result = patch(&before,json!([{"op":"replace","path":"emails[type eq \"work\" and primary eq false]","value":{"primary":true}}]),ResourceKind::User).unwrap();
        assert_eq!(result["emails"][0]["primary"], false);
        assert_eq!(
            result["emails"][1],
            json!({"value":"work@example.test","type":"work","primary":true})
        );
        let result = patch(
            &before,
            json!([{"op":"replace","path":"emails[primary eq false].primary","value":true}]),
            ResourceKind::User,
        )
        .unwrap();
        assert_eq!(result["emails"][0]["primary"], false);
        assert_eq!(result["emails"][1]["primary"], true);
    }

    #[test]
    fn adding_existing_email_can_move_primary_without_losing_its_type() {
        let mut before = user();
        before["emails"] = json!([{"value":"home@example.test","type":"home","primary":true},{"value":"work@example.test","type":"work","primary":false}]);
        let result = patch(&before,json!([{"op":"add","path":"emails","value":[{"value":"work@example.test","type":"work","primary":true}]}]),ResourceKind::User).unwrap();
        assert_eq!(result["emails"].as_array().unwrap().len(), 2);
        assert_eq!(result["emails"][0]["primary"], false);
        assert_eq!(result["emails"][1]["primary"], true);
    }

    #[test]
    fn email_same_value_with_different_type_is_a_distinct_record() {
        let mut before = user();
        before["emails"] = json!([{"value":"same@example.test","type":"home"}]);
        let result = patch(&before,json!([{"op":"add","path":"emails","value":[{"value":"same@example.test","type":"work"}]}]),ResourceKind::User).unwrap();
        assert_eq!(result["emails"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn email_duplicate_add_uses_the_schema_case_insensitive_comparison() {
        let mut before = user();
        before["emails"] =
            json!([{"value":"Person@example.test","type":"Work","display":"Preserved"}]);
        let result = patch(&before,json!([{"op":"add","path":"emails","value":[{"value":"person@example.test","type":"work","primary":true}]}]),ResourceKind::User).unwrap();
        assert_eq!(result["emails"].as_array().unwrap().len(), 1);
        assert_eq!(result["emails"][0]["display"], "Preserved");
        assert_eq!(result["emails"][0]["primary"], true);
    }

    #[test]
    fn member_value_filters_remain_exact_and_malformed_selector_fails_atomically() {
        let id = "2b07f717-77e2-4e7b-9622-f6ef624a437b";
        let before =
            json!({"schemas":[GROUP_SCHEMA],"displayName":"Editors","members":[{"value":id}]});
        let result = patch(
            &before,
            json!([{"op":"remove","path":format!("members[value eq \"{}\"]",id.to_uppercase())}]),
            ResourceKind::Group,
        )
        .unwrap();
        assert_eq!(result["members"].as_array().unwrap().len(), 1);
        assert!(patch(&before,json!([{"op":"replace","path":"displayName","value":"Changed"},{"op":"remove","path":"members[value eq]"}]),ResourceKind::Group).is_err());
        assert_eq!(before["displayName"], "Editors");
    }

    #[test]
    fn generated_user_member_type_is_available_to_compound_patch_filters() {
        let id = "2b07f717-77e2-4e7b-9622-f6ef624a437b";
        let before = GroupInput::parse(
            json!({"schemas":[GROUP_SCHEMA],"displayName":"Editors","members":[{"value":id}]}),
        )
        .unwrap()
        .document();
        let result = patch(&before,json!([{"op":"remove","path":format!("members[type eq \"user\" and value eq \"{id}\"]")}]),ResourceKind::Group).unwrap();
        assert!(result["members"].as_array().unwrap().is_empty());
    }

    #[test]
    fn password_patch_is_rejected_instead_of_acknowledged() {
        for operation in [
            json!({"op":"replace","path":"password","value":"secret"}),
            json!({"op":"add","value":{"password":"secret"}}),
        ] {
            assert_eq!(
                patch(&user(), json!([operation]), ResourceKind::User)
                    .unwrap_err()
                    .scim_type(),
                Some("mutability")
            );
        }
    }

    #[test]
    fn username_profile_rejects_disallowed_space_and_directionality() {
        for name in ["two words", "a\u{200b}b", "abc\u{05d0}"] {
            let mut input = user();
            input["userName"] = json!(name);
            assert!(UserInput::parse(input).is_err(), "{name:?}");
        }
    }

    #[test]
    fn user_requires_a_stable_external_id_and_never_keeps_passwords() {
        let input = json!({"schemas":[USER_SCHEMA],"userName":"person@example.test","externalId":"opaque-subject","password":"never-store","active":true});
        let user = UserInput::parse(input).unwrap();
        assert_eq!(user.external_id, "opaque-subject");
        assert!(user.profile.get("password").is_none());
        assert!(
            UserInput::parse(json!({"schemas":[USER_SCHEMA],"userName":"person@example.test"}))
                .is_err()
        );
    }

    #[test]
    fn attribute_names_are_case_insensitive_and_ambiguous_duplicates_fail() {
        let user = UserInput::parse(
            json!({"SCHEMAS":[USER_SCHEMA],"USERNAME":"One","EXTERNALID":"subject","ACTIVE":false}),
        )
        .unwrap();
        assert_eq!(user.user_name, "One");
        assert!(!user.active);
        assert!(UserInput::parse(json!({"schemas":[USER_SCHEMA],"userName":"One","UserName":"Two","externalId":"subject"})).is_err());
    }

    #[test]
    fn okta_pathless_deactivation_patch_is_atomic() {
        let before = json!({"schemas":[USER_SCHEMA],"userName":"person","externalId":"stable","active":true});
        let patch = json!({"schemas":[PATCH_SCHEMA],"Operations":[{"op":"replace","value":{"active":false}}]});
        let result = patch_resource(&before, patch, ResourceKind::User).unwrap();
        assert_eq!(result["active"], false);
        assert_eq!(result["externalId"], "stable");
        let invalid = json!({"schemas":[PATCH_SCHEMA],"Operations":[{"op":"replace","path":"active","value":false},{"op":"remove","path":"userName"}]});
        assert!(patch_resource(&before, invalid, ResourceKind::User).is_err());
        assert_eq!(before["active"], true);
    }

    #[test]
    fn stable_subject_cannot_change_via_patch() {
        let before = json!({"schemas":[USER_SCHEMA],"userName":"person","externalId":"stable","active":true});
        let patch = json!({"schemas":[PATCH_SCHEMA],"Operations":[{"op":"replace","path":"externalId","value":"attacker"}]});
        assert_eq!(
            patch_resource(&before, patch, ResourceKind::User)
                .unwrap_err()
                .scim_type(),
            Some("mutability")
        );
    }

    #[test]
    fn group_member_selector_removes_only_the_selected_member() {
        let a = "2b07f717-77e2-4e7b-9622-f6ef624a437b";
        let b = "bd9c8c1c-1cfa-4f41-b254-bdbcf324ee8d";
        let before = json!({"schemas":[GROUP_SCHEMA],"displayName":"Editors","members":[{"value":a},{"value":b}]});
        let patch = json!({"schemas":[PATCH_SCHEMA],"Operations":[{"op":"remove","path":format!("members[value eq \"{a}\"]")}]});
        let result = patch_resource(&before, patch, ResourceKind::Group).unwrap();
        assert_eq!(result["members"], json!([{"value":b,"type":"User"}]));
        assert_eq!(before["members"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn group_add_deduplicates_members_and_replace_can_clear_them() {
        let a = "2b07f717-77e2-4e7b-9622-f6ef624a437b";
        let before =
            json!({"schemas":[GROUP_SCHEMA],"displayName":"Editors","members":[{"value":a}]});
        let add = json!({"schemas":[PATCH_SCHEMA],"Operations":[{"op":"add","path":"members","value":[{"value":a}]}]});
        assert_eq!(
            patch_resource(&before, add, ResourceKind::Group).unwrap()["members"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let clear = json!({"schemas":[PATCH_SCHEMA],"Operations":[{"op":"replace","path":"members","value":[]}]});
        assert_eq!(
            patch_resource(&before, clear, ResourceKind::Group).unwrap()["members"],
            json!([])
        );
    }

    #[test]
    fn unsupported_nested_group_members_are_rejected_and_absent_removal_is_safe() {
        let group = json!({"schemas":[GROUP_SCHEMA],"displayName":"Editors","members":[{"value":"2b07f717-77e2-4e7b-9622-f6ef624a437b","type":"Group"}]});
        assert!(GroupInput::parse(group).is_err());
        let before = json!({"schemas":[GROUP_SCHEMA],"displayName":"Editors","members":[]});
        let patch = json!({"schemas":[PATCH_SCHEMA],"Operations":[{"op":"remove","path":"members[value eq \"missing\"]"}]});
        assert_eq!(
            patch_resource(&before, patch, ResourceKind::Group).unwrap()["members"],
            json!([])
        );
    }
}
