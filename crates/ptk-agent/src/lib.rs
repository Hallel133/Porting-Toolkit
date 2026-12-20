//! Porting Toolkit's AI agent: a Claude API conversation that can inspect
//! the game, change the project and run exports, with the user approving
//! everything that changes something.
//!
//! The loop runs in the app rather than on a server, so the game never
//! leaves the computer as a whole: only what the agent reads is sent.

mod agent;
mod credentials;
mod tools;

pub use agent::{Agent, DEFAULT_EFFORT, EFFORTS, End, Event, MODELS, Mode};
pub use anthropic::Client;
pub use credentials::{Source, connect, forget_key, save_key};
pub use tools::{COMMANDS_SANDBOXED, Risk, Workspace};

#[cfg(test)]
mod tests;
