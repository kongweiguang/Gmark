// @author kongweiguang

//! Thin root-crate facade forwarding local resource IO to `gmark-infrastructure`.

#[cfg(test)]
use std::path::{Path, PathBuf};

#[cfg(test)]
use gmark_markdown::ResourceKind;

pub(crate) use gmark_infrastructure::resource_io::*;

#[cfg(test)]
#[path = "../../tests/unit/resource_io.rs"]
mod tests;
