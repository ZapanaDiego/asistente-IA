//! Storage, SQLite repositories (RO WAL + FTS5), atomic symlink-preserving Markdown sync,
//! context-aware reminder delivery, email importance scoring, and conversation memory for Carlos.

pub mod agenda;
pub mod mail_search;
pub mod memory;
pub mod reminders;

pub use agenda::{
    AgendaRepository, CalendarHandler, CarlosCalRepository, CommandHandler, DaySummary,
    HandlerRegistry, UnifiedTasksHandler,
};
pub use mail_search::{
    dedupe_by_thread, extract_email_address, parse_email_date_lima, ImportanceScorer,
    MailFilterConfig, MailFilterConfigLoader, MailFtsIndex, MailIndexStats, MailQueryBuilder,
    MailSummaryEs, RichMailSummary, RichMailThread, RichMailThreadMessage,
};
pub use memory::{ConversationMemory, MemoryTurn, LIMIT_CHARS, LIMIT_TURNS};
pub use reminders::{
    add_reminder, complete_matching, deliver_due, detect_context, flush_focus_summary,
    handle_reminders_action, list_active, list_pending, open_tasks, safe_read_markdown,
    safe_write_markdown, set_focus, snooze_last_or_single, start_focus, stop_focus,
    sync_markdown_deadlines, update_reminder, DeliveryReport, MarkdownWriteResult, ReminderItem,
};
