// @author kongweiguang

//! JSON Lines (`FormatId::JSON_LINES`) subdomain: streaming validation, record filtering,
//! single-record source transaction editing, and virtualized list rendering.

pub mod model;
pub mod render;

pub use model::JsonLinesState;
