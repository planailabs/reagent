//! Files: read, write, edit, grep, glob, ls, in the task's places
//! (done by the machine its checkout is on: `reagent_machine::files`).

use std::sync::Arc;

use reagent_machine::files::{EditArgs, FileOp, GlobArgs, Grep, Ls, Read, Write};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::{RoleServer, tool, tool_router};

use super::{caller, file};
use crate::app::App;

#[derive(Clone)]
pub struct FsTools(pub Arc<App>);

impl FsTools {
    async fn run(&self, tool: &str, op: FileOp, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        file(&self.0, &t, &p, tool, op).await
    }
}

#[tool_router(server_handler)]
impl FsTools {
    #[tool(description = "Read a text file's lines, numbered (400 at a time; the end says where to read on).")]
    async fn read(&self, Parameters(a): Parameters<Read>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        self.run("fs.read", FileOp::Read(a), ctx).await
    }

    #[tool(description = "Write a file (made with its folders, or replaced).")]
    async fn write(&self, Parameters(a): Parameters<Write>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        self.run("fs.write", FileOp::Write(a), ctx).await
    }

    #[tool(description = "Change part of a file: replace an exact string (old → new, once, or all = true), or append / insert (before a line, or after an exact passage) / delete (lines, or an exact passage).")]
    async fn edit(&self, Parameters(a): Parameters<EditArgs>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        self.run("fs.edit", FileOp::Edit(a), ctx).await
    }

    #[tool(description = "Search files for a regular expression (respects .gitignore): matching lines with their paths and numbers, 100 a page.")]
    async fn grep(&self, Parameters(a): Parameters<Grep>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        self.run("fs.grep", FileOp::Grep(a), ctx).await
    }

    #[tool(description = "Files matching a glob (respects .gitignore), at most 500.")]
    async fn glob(&self, Parameters(a): Parameters<GlobArgs>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        self.run("fs.glob", FileOp::Glob(a), ctx).await
    }

    #[tool(description = "A folder's entries (folders end in /), with file sizes.")]
    async fn ls(&self, Parameters(a): Parameters<Ls>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        self.run("fs.ls", FileOp::Ls(a), ctx).await
    }
}
