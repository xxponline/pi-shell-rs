//! Reusable `pi --mode rpc` connection layer.

pub mod bridge;
pub mod client;
pub mod jsonl;
pub mod process;
pub mod trust;

pub use bridge::{
    ToolExecResult, ToolExecutor, ToolInjection, ToolSpec, error_response, manifest_response,
    result_response,
};
pub use trust::{TRUST_STATUS_KEY, TRUST_STATUS_TRUSTED, TRUST_STATUS_UNTRUSTED};
pub use client::{ClientError, ClientEvent, CommandSender, QuitOutcome, ResponsePolicy, RpcClient};
pub use jsonl::{Direction, OutgoingCommand, WireMessage};
pub use process::{resolve_binary, StderrLine, Transport, TransportEvent};
