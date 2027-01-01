// @author kongweiguang

//! Consolidated integration test suite for `gmark-plugin-sdk`.

#[path = "suites/open_policy.rs"]
mod open_policy;
#[path = "suites/plugin_contracts_ext.rs"]
mod plugin_contracts_ext;
#[path = "suites/sdk_contracts.rs"]
mod sdk_contracts;
#[path = "suites/split_host_interactions.rs"]
mod split_host_interactions;
