//! Worktrees: start one (the task moves into it), see what changed, merge
//! it back (now, or once the person approves, per project), drop it.

use std::path::Path;
use std::sync::Arc;

use reagent_store::Worktree;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::{RoleServer, schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::json;

use super::caller;
use crate::app::{App, MergeAnswer};
use crate::git::{self, Merged, Strategy};
use crate::review::Review;

#[derive(Clone)]
pub struct GitTools(pub Arc<App>);

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Start {
    /// The new branch (default reagent/<task>).
    pub branch: Option<String>,
    /// What it starts from (default: the branch the project is on; in a
    /// persistent worktree, its branch, the only base there).
    pub base: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Diff {
    /// Only which files changed and how much.
    #[serde(default)]
    pub stat: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Merge {
    /// merge (default), squash or rebase.
    pub strategy: Option<Strategy>,
    /// The merge (or squashed) commit's message.
    pub message: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Drop {
    /// Throw away its work not in the base (unmerged commits, uncommitted files): asks the person first.
    #[serde(default, alias = "force")]
    pub discard: bool,
}

fn worktree(t: &reagent_store::Task) -> Result<Worktree, String> {
    t.worktree.as_ref().map(|w| w.0.clone()).ok_or_else(|| "you aren't in a worktree: git.worktree_start makes one".into())
}

#[tool_router(server_handler)]
impl GitTools {
    #[tool(description = "Start working in your own git worktree: a new branch from a base, checked out apart; your working directory moves there.")]
    async fn worktree_start(&self, Parameters(a): Parameters<Start>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        if let Some(w) = &t.worktree {
            return Err(format!("you're already in a worktree ({} on {})", w.0.path, w.0.branch));
        }
        let home = match &t.home {
            Some(n) => Some(self.0.worktrees_on(&t.machine).get(&p.slug, n).await?),
            None => None,
        };
        let base = match (a.base.filter(|b| !b.trim().is_empty()), &home) {
            (Some(b), Some(h)) if b != h.branch => return Err(format!("you work in the persistent worktree {} ({}): your worktree branches from {} and merges back into it, not {b}", h.name, h.path, h.branch)),
            (_, Some(h)) => h.branch.clone(),
            (Some(b), None) => b,
            (None, None) => self.0.machine(&t).branch(Path::new(&p.path)).await?,
        };
        let branch = a.branch.unwrap_or_else(|| git::branch_for(&t.title, &t.id));
        let path = self.0.worktree_dir(&self.0.machine(&t), &p, &branch).await?;
        self.0.machine(&t).add_worktree(git::Add { project: (&p.path).into(), path: path.clone(), branch: branch.clone(), base: base.clone(), reuse: false, in_repo: p.worktrees == "repo" }).await?;
        let w = Worktree { path: path.display().to_string(), branch: branch.clone(), base: base.clone() };
        self.0.store.set_cwd(&t.id, &w.path, Some(&w)).await.map_err(|e| e.to_string())?;
        Ok(format!("worktree {} on branch {branch} (from {base}); your working directory is there now. Commit as you go; git.worktree_merge brings it back.", w.path))
    }

    #[tool(description = "Your worktree's status: branch, commits ahead of the base, uncommitted changes.")]
    async fn worktree_status(&self, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        let w = worktree(&t)?;
        let (_, ahead) = self.0.machine(&t).work_state(&w.path, &w.base).await?.work()?;
        Ok(format!("{} (from {}), {ahead} commit(s) ahead\n{}", w.branch, w.base, self.0.machine(&t).status(&w.path).await?))
    }

    #[tool(description = "What your worktree changed against its base (committed and not), or only the files (stat).")]
    async fn worktree_diff(&self, Parameters(a): Parameters<Diff>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        let w = worktree(&t)?;
        let d = self.0.machine(&t).diff(&w.path, &w.base, a.stat).await?;
        Ok(if d.trim().is_empty() { "no changes".into() } else { d })
    }

    #[tool(description = "Merge your worktree's branch into its base (commit everything first). Per project it merges at once, after a reviewer approves it (it may send it back with what to fix), or after the person approves; conflicts are named for you to resolve in the worktree (merge the base into it there), then merge again.")]
    async fn worktree_merge(&self, Parameters(a): Parameters<Merge>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        let w = worktree(&t)?;
        let strategy = a.strategy.unwrap_or(Strategy::Merge);
        let message = a.message.unwrap_or_else(|| format!("{} (reagent task {})", t.title, &t.id[..8]));
        let state = self.0.machine(&t).work_state(&w.path, &w.base).await?;
        let (changes, ahead) = state.work()?;
        if changes > 0 {
            return Err("the worktree has uncommitted changes: commit them first".into());
        }
        if ahead == 0 {
            return Ok(format!("nothing to merge: {} has no commits beyond {}", w.branch, w.base));
        }
        let mut summary = json!({"branch": w.branch, "base": w.base, "strategy": strategy, "message": message, "ahead": ahead, "stat": self.0.machine(&t).diff(&w.path, &w.base, true).await.unwrap_or_default()});
        let mut reviewed = String::new();
        let mut ask = p.merge == "approve";
        if p.merge == "review" {
            let head = state.head.ok_or("the worktree has no commit")?;
            match crate::review::merge(&self.0, &t, &p, &w, &head, &message).await? {
                Review::Approved(why) => reviewed = format!("\n\nThe reviewer approved it:\n{why}"),
                Review::Rejected(why) => {
                    return Ok(format!(
                        "not merged: the reviewer sent it back:\n\n{why}\n\nFix what it names in the worktree, commit, and merge again."
                    ));
                }
                Review::Person(why) => {
                    summary["review"] = json!(why);
                    ask = true;
                }
            }
        }
        if ask {
            match self.0.wait_merge(&t.id, summary).await? {
                MergeAnswer::Merge => {}
                MergeAnswer::Reject(why) => return Ok(format!("not merged: the person sent it back: {why}")),
            }
        }
        // Under the project's merge locks, held by this task's tree (what it holds already counts).
        let holder = crate::locks::holder_of(&self.0, &t).await;
        let taken = crate::locks::for_merge(&self.0, &p, &holder).await?;
        let r = self.0.machine(&t).merge(git::Merge { project: (&p.path).into(), dir: (&w.path).into(), branch: w.branch.clone(), base: w.base.clone(), strategy, message }).await;
        crate::locks::release(&self.0, &holder, &taken).await;
        Ok(match r? {
            Merged::Done { commit } => format!("merged {} into {} ({commit}). The worktree stays until git.worktree_drop.{reviewed}", w.branch, w.base),
            Merged::Nothing => "nothing to merge".into(),
            Merged::Conflicts { files } => format!("conflicts in: {}. Nothing was changed in {}. Resolve them in your worktree (git merge {} there, fix, commit), then merge again.", files.join(", "), w.base, w.base),
        })
    }

    #[tool(description = "Remove your worktree and its branch (refused while it has work not in its base: unmerged commits, uncommitted or untracked files; discard = true throws that away, after the person approves); your working directory goes back to the project (or your persistent worktree).")]
    async fn worktree_drop(&self, Parameters(a): Parameters<Drop>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        let w = worktree(&t)?;
        self.0.machine(&t).remove_worktree(git::Remove { project: (&p.path).into(), dir: (&w.path).into(), branch: w.branch.clone(), base: w.base.clone(), discard: a.discard }).await?;
        let back = match &t.home {
            Some(n) => self.0.worktrees_on(&t.machine).get(&p.slug, n).await.map(|h| h.path).unwrap_or_else(|_| p.path.clone()),
            None => p.path.clone(),
        };
        self.0.store.set_cwd(&t.id, &back, None).await.map_err(|e| e.to_string())?;
        Ok(format!("removed {} and {}; your working directory is {back} again", w.path, w.branch))
    }
}
