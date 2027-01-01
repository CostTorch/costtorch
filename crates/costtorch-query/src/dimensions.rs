//! Stored dimension decoding and loading within calculation snapshots.

use costtorch_core::dimension::{Dimension, DimensionType};
use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::{FromRow, PgPool};
use std::time::Duration;

use crate::{
    QueryError, QuerySession, classify_database_error,
    executor::{MAX_RESULT_ROWS, ResultBudget},
};

#[derive(Debug, FromRow)]
struct DimensionRow {
    name: String,
    label: String,
    r#type: String,
    expression: Option<String>,
    rules: Option<Value>,
    fallback: Option<String>,
    allocation: Option<Value>,
    revision: i64,
    definition_hash: Option<String>,
}

impl DimensionRow {
    fn decode(self) -> Result<Dimension, QueryError> {
        let decode_error = |field, source| QueryError::StoredDimension {
            name: self.name.clone(),
            field,
            source,
        };
        let dim_type: DimensionType = serde_json::from_value(Value::String(self.r#type))
            .map_err(|source| decode_error("type", source))?;
        // SQL NULL denotes an absent optional definition, not a decoding failure.
        // Builtins seeded by migrations have NULL rules and allocation.
        let rules = self
            .rules
            .map(serde_json::from_value)
            .transpose()
            .map_err(|source| decode_error("rules", source))?
            .unwrap_or_default();
        let allocation = self
            .allocation
            .map(serde_json::from_value)
            .transpose()
            .map_err(|source| decode_error("allocation", source))?;
        if dim_type == DimensionType::Allocation && allocation.is_none() {
            return Err(QueryError::CalculationInvariant(format!(
                "Stored allocation dimension '{}' has no allocation definition",
                self.name
            )));
        }
        Ok(Dimension {
            name: self.name,
            label: self.label,
            dim_type,
            expression: self.expression,
            rules,
            fallback: self.fallback.unwrap_or_else(|| "Other".to_string()),
            allocation,
            revision: self.revision,
            definition_hash: self.definition_hash,
        })
    }
}

impl QuerySession {
    /// Load and decode stored definitions from the same calculation snapshot.
    ///
    /// # Errors
    /// Rejects corrupt definitions, database failures, and exhausted execution budgets.
    pub async fn load_stored_dimensions(&mut self) -> Result<Vec<Dimension>, QueryError> {
        self.apply_remaining_timeout().await?;
        let mut stream = sqlx::query_as::<_, DimensionRow>(
            "SELECT name, label, type, expression, rules, fallback, allocation, revision, definition_hash FROM dimensions ORDER BY name LIMIT 10001",
        ).fetch(self.connection());
        let mut dimensions = Vec::new();
        let mut budget = ResultBudget::default();
        while let Some(row) = stream.try_next().await.map_err(classify_database_error)? {
            let row_bytes = row
                .name
                .len()
                .saturating_add(row.label.len())
                .saturating_add(row.expression.as_ref().map_or(0, String::len))
                .saturating_add(row.fallback.as_ref().map_or(0, String::len))
                .saturating_add(
                    row.rules
                        .as_ref()
                        .map_or(0, |value| value.to_string().len()),
                )
                .saturating_add(
                    row.allocation
                        .as_ref()
                        .map_or(0, |value| value.to_string().len()),
                );
            budget.record(row_bytes)?;
            dimensions.push(row.decode()?);
        }
        debug_assert!(dimensions.len() <= MAX_RESULT_ROWS);
        Ok(dimensions)
    }
}

/// Load definitions using a bounded read-only snapshot.
///
/// # Errors
/// Returns stored-definition, database, and deadline errors without substituting rules.
pub async fn load_stored_dimensions(
    pool: &PgPool,
    timeout: Duration,
) -> Result<Vec<Dimension>, QueryError> {
    let mut session = QuerySession::begin(pool, timeout).await?;
    let definitions = session.load_stored_dimensions().await?;
    session.finish().await?;
    Ok(definitions)
}

/// Fetch one definition, preserving absence separately from corrupted state.
///
/// # Errors
/// Returns stored-definition, database, and deadline errors.
pub async fn load_stored_dimension(
    pool: &PgPool,
    name: &str,
    timeout: Duration,
) -> Result<Option<Dimension>, QueryError> {
    let mut session = QuerySession::begin(pool, timeout).await?;
    let row = sqlx::query_as::<_, DimensionRow>(
        "SELECT name, label, type, expression, rules, fallback, allocation, revision, definition_hash FROM dimensions WHERE name = $1",
    ).bind(name).fetch_optional(session.connection()).await.map_err(classify_database_error)?;
    let dimension = row.map(DimensionRow::decode).transpose()?;
    session.finish().await?;
    Ok(dimension)
}

/// Merge request-local definitions with stored definitions, with inline precedence.
pub fn merge_dimensions(inline: Vec<Dimension>, stored: Vec<Dimension>) -> Vec<Dimension> {
    let inline_names: std::collections::HashSet<String> = inline
        .iter()
        .map(|dimension| dimension.name.clone())
        .collect();
    let mut result = inline;
    result.extend(
        stored
            .into_iter()
            .filter(|dimension| !inline_names.contains(&dimension.name)),
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_row(dim_type: &str) -> DimensionRow {
        DimensionRow {
            name: "team".to_owned(),
            label: "Team".to_owned(),
            r#type: dim_type.to_owned(),
            expression: None,
            rules: None,
            fallback: None,
            allocation: None,
            revision: 1,
            definition_hash: None,
        }
    }

    #[test]
    fn dimension_row_decode_handles_defaults_and_rejects_corrupt_definitions() {
        let builtin = sample_row("builtin").decode().unwrap();
        assert_eq!(builtin.dim_type, DimensionType::Builtin);
        assert_eq!(builtin.fallback, "Other");
        assert!(builtin.rules.is_empty());

        let mut bad_type = sample_row("unknown_kind");
        bad_type.name = "bad".to_owned();
        assert!(matches!(
            bad_type.decode(),
            Err(QueryError::StoredDimension { field: "type", .. })
        ));

        let mut bad_rules = sample_row("custom");
        bad_rules.rules = Some(json!("not-an-array"));
        assert!(matches!(
            bad_rules.decode(),
            Err(QueryError::StoredDimension { field: "rules", .. })
        ));

        let missing_alloc = sample_row("allocation");
        assert!(matches!(
            missing_alloc.decode(),
            Err(QueryError::CalculationInvariant(_))
        ));
    }

    #[test]
    fn merge_dimensions_gives_inline_definitions_precedence() {
        let mut inline_team = sample_row("custom").decode().unwrap();
        inline_team.label = "Inline Team".to_owned();
        let stored_team = sample_row("custom").decode().unwrap();
        let mut stored_env = sample_row("custom").decode().unwrap();
        stored_env.name = "env".to_owned();

        let merged = merge_dimensions(vec![inline_team], vec![stored_team, stored_env]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].name, "team");
        assert_eq!(merged[0].label, "Inline Team");
        assert_eq!(merged[1].name, "env");
    }
}
