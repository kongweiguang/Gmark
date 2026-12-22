// @author kongweiguang

use super::*;

/// 单一命令注册表视图。旧数组暂作为无分配的兼容入口，所有消费者所需的
/// 元数据与 surface 声明都从这里聚合，后续新增命令必须首先进入 `ALL_COMMANDS`。
pub fn editing_command_specs() -> Vec<EditingCommandSpec> {
    const ALL_COMMANDS: &[EditingCommandId] = &[
        EditingCommandId::Paragraph,
        EditingCommandId::Heading1,
        EditingCommandId::Heading2,
        EditingCommandId::Heading3,
        EditingCommandId::Heading4,
        EditingCommandId::Heading5,
        EditingCommandId::Heading6,
        EditingCommandId::BulletedList,
        EditingCommandId::NumberedList,
        EditingCommandId::TaskList,
        EditingCommandId::Quote,
        EditingCommandId::CodeBlock,
        EditingCommandId::Table,
        EditingCommandId::Image,
        EditingCommandId::Resource,
        EditingCommandId::Math,
        EditingCommandId::Mermaid,
        EditingCommandId::CalloutNote,
        EditingCommandId::CalloutTip,
        EditingCommandId::CalloutImportant,
        EditingCommandId::CalloutWarning,
        EditingCommandId::CalloutCaution,
        EditingCommandId::FootnoteDefinition,
        EditingCommandId::FootnoteReference,
        EditingCommandId::HorizontalRule,
        EditingCommandId::DuplicateBlock,
        EditingCommandId::MoveBlockUp,
        EditingCommandId::MoveBlockDown,
        EditingCommandId::DeleteBlock,
        EditingCommandId::Bold,
        EditingCommandId::Italic,
        EditingCommandId::Underline,
        EditingCommandId::Highlight,
        EditingCommandId::Superscript,
        EditingCommandId::Subscript,
        EditingCommandId::Strikethrough,
        EditingCommandId::InlineCode,
        EditingCommandId::InlineMath,
        EditingCommandId::Link,
        EditingCommandId::ClearFormatting,
    ];
    ALL_COMMANDS
        .iter()
        .copied()
        .map(|id| EditingCommandSpec {
            id,
            descriptor: id.descriptor(),
            surfaces: EditingCommandSurfaces {
                slash: SLASH_COMMANDS.contains(&id),
                block_menu: BLOCK_MENU_COMMANDS.contains(&id),
                transform: TRANSFORM_COMMANDS.contains(&id),
                insert: INSERT_COMMANDS.contains(&id),
                inline: INLINE_COMMANDS.contains(&id),
            },
        })
        .collect()
}

/// 最近使用命令历史持久化回调（由宿主在 Wave 3 接入 `PreferencesStore`）。
pub type EditingHistorySink = std::sync::Arc<dyn Fn(Vec<String>, &mut App) + Send + Sync>;

pub struct EditingCommandHistory {
    recent: Vec<EditingCommandId>,
    persist_sink: Option<EditingHistorySink>,
}

impl Global for EditingCommandHistory {}

pub fn normalized_recent_commands(ids: &[String]) -> Vec<EditingCommandId> {
    ids.iter()
        .filter_map(|id| EditingCommandId::from_stable_id(id))
        .filter(|command| SLASH_COMMANDS.contains(command))
        .fold(Vec::new(), |mut recent, command| {
            if !recent.contains(&command) && recent.len() < 5 {
                recent.push(command);
            }
            recent
        })
}

pub fn record_recent_command(
    recent: &mut Vec<EditingCommandId>,
    command: EditingCommandId,
) -> bool {
    if !SLASH_COMMANDS.contains(&command) {
        return false;
    }
    recent.retain(|existing| *existing != command);
    recent.insert(0, command);
    recent.truncate(5);
    true
}

impl EditingCommandHistory {
    /// 初始化空的命令历史容器（不再直接读取 `config.toml`，避免绕过 `PreferencesStore`）。
    pub fn init(cx: &mut App) {
        Self::init_with_recent(Vec::new(), cx);
    }

    /// 使用宿主从 `PreferencesStore` 加载的历史 ID 列表初始化最近使用命令；保留已注入的持久化回调。
    pub fn init_with_recent(recent: Vec<String>, cx: &mut App) {
        let normalized = normalized_recent_commands(&recent);
        let persist_sink = cx
            .try_global::<Self>()
            .and_then(|history| history.persist_sink.clone());
        cx.set_global(Self {
            recent: normalized,
            persist_sink,
        });
    }

    /// 注册最近使用命令持久化回调，由宿主统一通过 `PreferencesStore` 写盘。
    pub fn set_persist_callback(sink: EditingHistorySink, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self {
                recent: Vec::new(),
                persist_sink: Some(sink),
            });
            return;
        }
        cx.global_mut::<Self>().persist_sink = Some(sink);
    }

    /// 返回当前内存中的最近使用命令列表（最多 5 条）。
    pub fn recent(cx: &App) -> Vec<EditingCommandId> {
        cx.try_global::<Self>()
            .map(|history| history.recent.clone())
            .unwrap_or_default()
    }

    /// 记录一条已执行的编辑命令并在变更时通过已注册回调通知宿主持久化；绝不直接读写磁盘。
    pub fn record(command: EditingCommandId, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self {
                recent: Vec::new(),
                persist_sink: None,
            });
        }
        let (recent, sink) = {
            let history = cx.global_mut::<Self>();
            if !record_recent_command(&mut history.recent, command) {
                return;
            }
            let recent = history
                .recent
                .iter()
                .map(|command| command.stable_id().to_owned())
                .collect::<Vec<_>>();
            (recent, history.persist_sink.clone())
        };
        if let Some(sink) = sink {
            sink(recent, cx);
        }
    }
}

pub(super) fn descriptor(
    id: EditingCommandId,
    category: EditingCommandCategory,
    localization_key: &'static str,
    icon_path: &'static str,
    aliases: &'static [&'static str],
) -> EditingCommandDescriptor {
    EditingCommandDescriptor {
        id,
        category,
        localization_key,
        icon_path,
        shortcut: match id {
            EditingCommandId::Paragraph => Some("Mod-0"),
            EditingCommandId::Heading1 => Some("Mod-1"),
            EditingCommandId::Heading2 => Some("Mod-2"),
            EditingCommandId::Heading3 => Some("Mod-3"),
            EditingCommandId::Heading4 => Some("Mod-4"),
            EditingCommandId::Heading5 => Some("Mod-5"),
            EditingCommandId::Heading6 => Some("Mod-6"),
            EditingCommandId::Bold => Some("Mod-B"),
            EditingCommandId::Italic => Some("Mod-I"),
            EditingCommandId::Underline => Some("Mod-U"),
            EditingCommandId::Strikethrough => {
                #[cfg(target_os = "macos")]
                {
                    Some("Cmd+Shift+X")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    Some("Alt+Shift+5")
                }
            }
            EditingCommandId::InlineCode => Some("Mod-Shift-`"),
            EditingCommandId::Link => Some("Mod-K"),
            _ => None,
        },
        aliases,
    }
}

pub fn command_match_score(command: EditingCommandId, query: &str) -> Option<i64> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let descriptor = command.descriptor();
    descriptor
        .aliases
        .iter()
        .filter_map(|alias| {
            let alias = alias.to_lowercase();
            if alias.starts_with(&query) {
                Some(10_000 - alias.len() as i64)
            } else {
                alias
                    .find(&query)
                    .map(|index| 7_500 - index as i64 - alias.len() as i64)
            }
        })
        .max()
}

pub fn filter_commands(commands: &[EditingCommandId], query: &str) -> Vec<EditingCommandId> {
    let mut matches = commands
        .iter()
        .copied()
        .filter_map(|command| command_match_score(command, query).map(|score| (command, score)))
        .collect::<Vec<_>>();
    matches.sort_by_key(|item| std::cmp::Reverse(item.1));
    matches.into_iter().map(|(command, _)| command).collect()
}
