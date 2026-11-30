// @author kongweiguang

//! Thin root-crate facade forwarding local Harper spellchecking to `gmark-infrastructure`.

pub(crate) use gmark_infrastructure::spellcheck::*;

#[cfg(test)]
#[path = "../tests/unit/spellcheck.rs"]
mod tests;
