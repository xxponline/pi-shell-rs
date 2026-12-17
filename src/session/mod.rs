//! Headless session state machine (terminal- and network-independent).

mod blocks;
mod replay;
mod skill;
mod transcript;

pub use blocks::{Block, ToolExecution, ToolStatus};
pub use replay::{replay_file, replay_jsonl};
pub use skill::{ParsedSkillBlock, parse_skill_block};
pub use transcript::{ContextUsage, Entry, Phase, SessionState, StatsSnapshot, Usage};
