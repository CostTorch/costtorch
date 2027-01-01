#![deny(missing_docs)]
//! Compile CostTorch query types into parameterized `PostgreSQL` statements.
//!
//! [`compile_query`] targets `cost_lines`. [`compile_query_for_table`] also
//! supports the other FOCUS dataset tables.
//!
//! [`shift_time_range`] and the merge functions implement calendar period
//! comparison. [`invoice_tie_out`] implements billed-cost reconciliation.

/// Built-in test/fixture provider names excluded from default discovery and tie-outs.
pub const TEST_PROVIDER_NAMES: &[&str] = &["F64Probe", "TestProbe", "FormulaTest", "Test"];

/// SQL `NOT IN (...)` fragment matching [`TEST_PROVIDER_NAMES`].
pub const TEST_PROVIDER_NOT_IN: &str = "NOT IN ('F64Probe', 'TestProbe', 'FormulaTest', 'Test')";

/// SQL predicate excluding [`TEST_PROVIDER_NAMES`] from `cost_lines`.
pub const TEST_PROVIDER_PREDICATE: &str =
    "provider_name NOT IN ('F64Probe', 'TestProbe', 'FormulaTest', 'Test')";

mod allocation;
mod allocation_query;
pub use allocation_query::run_allocation_rows;
mod calculation;
pub use calculation::{
    CalculationResult, calculate, calculate_in_session, require_complete_allocation_inputs,
};
mod comparison;
mod coverage;
pub use coverage::{ExecutedQuery, MetricCoverage, MetricCoverageStatus};
mod dimensions;
pub use dimensions::{load_stored_dimension, load_stored_dimensions, merge_dimensions};
mod executor;
pub use executor::{QuerySession, bind_query_params, classify_database_error};
pub mod ingestion;
pub mod provenance;
mod query;
mod reconciliation;

pub use allocation::{
    AllocatedAmount, AllocationAmount, AllocationError, AllocationWeight, allocate_exact,
};
pub use comparison::{merge_comparison_rows, merge_time_series_comparison_rows, shift_time_range};
pub use query::{
    CompiledFilter, CompiledQuery, CurrencyCheck, DimensionValuesCompiled, DimensionValuesOptions,
    MetricCoverageQuery, QueryError, QueryParam, ValueSort, compile_dimension_values_query,
    compile_filter, compile_filter_with_dims, compile_query, compile_query_for_table,
    is_safe_identifier, is_safe_tag_key,
};
pub use reconciliation::{
    IssuerTieOut, TieOutRequest, TieOutResult, TieOutStatus, invoice_tie_out,
    invoice_tie_out_with_timeout,
};
