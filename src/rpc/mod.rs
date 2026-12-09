//! Reusable `pi --mode rpc` connection layer.

pub mod bridge;
pub mod client;
pub mod jsonl;
pub mod process;

pub use bridge::{
    ToolExecResult, ToolExecutor, ToolInjection, ToolSpec, error_response, manifest_response,
    result_response,
};
pub use client::{ClientError, ClientEvent, CommandSender, QuitOutcome, ResponsePolicy, RpcClient};
pub use jsonl::{Direction, OutgoingCommand, WireMessage};
pub use process::{resolve_binary, StderrLine, Transport, TransportEvent};
