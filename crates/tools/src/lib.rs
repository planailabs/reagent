//! reagent's core: projects and tasks on subnet, the tools tasks use (as MCP
//! servers), the hooks subnet asks, memory, skills, worktrees and policy.

pub mod config;
pub mod evaluator;
pub mod memory;
pub mod plugins;
pub mod policy;
pub mod skills;
pub mod app;
pub mod cluster;
pub mod cron;
pub mod design;
pub mod devshell;
pub mod gitsync;
pub mod hooks;
pub mod locks;
pub mod machines;
pub mod mcp;
pub mod notify;
pub mod oauth;
pub mod persistent;
pub mod review;
pub mod services;
pub mod source;
pub mod sweeper;
pub mod templates;
pub mod triggers;

pub use reagent_machine::{edit, git, rules};
