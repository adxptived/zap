//! The production IContextMenu allocation/insertion policy. A portable sink
//! lets tests reject a given insertion without manipulating a real Explorer menu.
use crate::settings::{Language, MenuAction, MenuLayout, ShellMenuConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Insert {
    Begin {
        grouped: bool,
    },
    Separator {
        pos: u32,
    },
    Item {
        pos: u32,
        id: u32,
        action: MenuAction,
    },
    Attach {
        pos: u32,
        id: u32,
    },
}

pub(crate) struct Query {
    pub index: u32,
    pub first: u32,
    pub last: u32,
    pub flags: u32,
    pub has_selection: bool,
}

impl Query {
    /// The host owns this disabled item. It consumes one ID but must not
    /// expose a verb, even to callers bypassing the native disabled state.
    pub fn explain_limit(
        self,
        config: &ShellMenuConfig,
        actions: &mut Vec<MenuAction>,
        emit_disabled: impl FnOnce(u32, u32, &'static str) -> bool,
    ) -> u32 {
        actions.clear();
        if self.last < self.first
            || !config.visible(true, self.flags)
            || config.build_actions().is_empty()
        {
            return 0;
        }
        let label = match config.language.resolve() {
            Language::Russian => "Zap: слишком большой выбор · разбейте на части",
            _ => "Zap: selection too large · split into smaller groups",
        };
        u32::from(emit_disabled(self.index, self.first, label))
    }

    /// Return IDs consumed. The non-invokable submenu header occupies the
    /// final ID only after every child and its parent have actually succeeded.
    pub fn populate(
        self,
        config: &ShellMenuConfig,
        actions: &mut Vec<MenuAction>,
        mut emit: impl FnMut(Insert) -> bool,
    ) -> u32 {
        actions.clear();
        if !config.visible(self.has_selection, self.flags) {
            return 0;
        }
        let built = config.build_actions();
        let grouped = config.layout == MenuLayout::Submenu;
        let count = built.len() as u32;
        let needed = count + u32::from(grouped);
        if count == 0
            || self.last < self.first
            || self.last - self.first < needed - 1
            || !emit(Insert::Begin { grouped })
        {
            return 0;
        }
        let mut pos = if grouped { 0 } else { self.index };
        for (idx, &(action, sep)) in built.iter().enumerate() {
            if sep {
                if !emit(Insert::Separator { pos }) {
                    return 0;
                }
                pos += 1;
            }
            if !emit(Insert::Item {
                pos,
                id: self.first + idx as u32,
                action,
            }) {
                return actions.len() as u32;
            }
            // u32::MAX is also the sentinel for append-at-end on Win32.
            pos = pos.saturating_add(1);
            if !grouped {
                actions.push(action);
            }
        }
        if grouped {
            if !emit(Insert::Attach {
                pos: self.index,
                id: self.first + count,
            }) {
                return 0;
            }
            actions.extend(built.into_iter().map(|(action, _)| action));
        }
        needed
    }
}
