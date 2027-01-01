// @author kongweiguang

//! 进程级共享字体数据库与系统字体族列表缓存入口。
//!
//! 避免 PDF、Typst、SVG 与导出管线在进程内各自重复扫描系统字体目录（原本最多 4 次）。
//! 通过按类型索引的 `OnceLock<Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>>`
//! 保持 `gmark-ui` 零新增 `fontdb` / `resvg` 依赖，同时让下游 crate 共享同一个
//! `Arc<fontdb::Database>` 单例。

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

/// 获取或初始化指定类型 `T` 的进程级共享字体数据库实例（典型用法：`T = fontdb::Database`）。
///
/// 锁中毒时仍安全恢复读取已有槽位，不向调用方传播 panic。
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

/// 返回已缓存的进程级共享字体数据库实例（若尚未初始化则返回 `None`）。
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

/// 缓存并返回去重、排序后的系统字体族列表（整个进程仅执行一次 `loader`）。
pub fn shared_system_font_families(loader: impl FnOnce() -> Vec<String>) -> Arc<[String]> {
    Arc::clone(system_font_families_slot().get_or_init(|| {
        let mut families = loader();
        families.retain(|name| !name.trim().is_empty());
        families.sort_unstable();
        families.dedup();
        Arc::from(families)
    }))
}
