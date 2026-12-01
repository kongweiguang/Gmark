// @author kongweiguang

use super::*;
use std::collections::BTreeMap;

mod state;
use state::*;

mod constructor;
mod controls;
mod dropdowns;
mod editor_page;
mod image_page;
mod input_controls;
mod launch;
mod navigation;
mod option_controls;
mod persistence;
mod render;
mod search;
mod search_results;
mod shortcut_labels;
mod shortcuts;
mod startup_page;
mod status_bar_page;
mod theme_page;

pub(crate) use launch::open_preferences_window;
#[cfg(test)]
use launch::open_preferences_window_with_state;

#[cfg(test)]
#[path = "../../../../tests/unit/config/preferences.rs"]
mod tests;
