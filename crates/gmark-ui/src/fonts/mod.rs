// @author kongweiguang

//! Process-level shared font database and system font family list cache entries.
//!
//! Avoid duplicate scanning of the system font directory within processes for PDF, Typst, SVG, and
//! exported files (originally up to 4 times). Maintain `gmark-ui` by using
//! `OnceLock<Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>>` based on types. Ensure that no
//! new `fontdb`/`resvg` dependencies are created, and allow downstream crates to share the same
//! `Arc<fontdb::Database>` singleton.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

fn font_db_slots() -> &'static Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>> {
    static SLOTS: OnceLock<Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>> = OnceLock::new();
    SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn system_font_families_slot() -> &'static OnceLock<Arc<[String]>> {
    static FAMILIES: OnceLock<Arc<[String]>> = OnceLock::new();
    &FAMILIES
}

/// Gets or initializes a process-level shared font database instance of the specified type `T` (Typical usage: `T = fontdb::Database`).
///
/// It is still possible to safely recover from lock poisoning by reading the existing slot, without causing a panic to the caller.
pub fn shared_font_database_or_init<T: Send + Sync + 'static>(init: impl FnOnce() -> T) -> Arc<T> {
    let type_id = TypeId::of::<T>();
    let mut guard = font_db_slots()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = guard.get(&type_id)
        && let Ok(typed) = Arc::clone(existing).downcast::<T>()
    {
        return typed;
    }
    let created = Arc::new(init());
    let erased: Arc<dyn Any + Send + Sync> = Arc::clone(&created) as Arc<dyn Any + Send + Sync>;
    guard.insert(type_id, erased);
    created
}

/// Return the cached process-level shared font database instance (if it has not been initialized, return `None`).
#[must_use]
pub fn get_shared_font_database<T: Send + Sync + 'static>() -> Option<Arc<T>> {
    let type_id = TypeId::of::<T>();
    let guard = font_db_slots()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard
        .get(&type_id)
        .and_then(|existing| Arc::clone(existing).downcast::<T>().ok())
}

/// Cache and return the deduplicated and sorted system font family list (This operation is performed only once during the entire process `loader`).
pub fn shared_system_font_families(loader: impl FnOnce() -> Vec<String>) -> Arc<[String]> {
    Arc::clone(system_font_families_slot().get_or_init(|| {
        let mut families = loader();
        families.retain(|name| !name.trim().is_empty());
        families.sort_unstable();
        families.dedup();
        Arc::from(families)
    }))
}
