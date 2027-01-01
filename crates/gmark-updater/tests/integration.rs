// @author kongweiguang

//! Consolidated integration test suite for `gmark-update-core`.

#[path = "suites/manifest_contract.rs"]
mod manifest_contract;
#[path = "suites/protocol_v2.rs"]
mod protocol_v2;
#[path = "suites/staging_protocol.rs"]
mod staging_protocol;
#[cfg(feature = "transport")]
#[path = "suites/transport.rs"]
mod transport;
