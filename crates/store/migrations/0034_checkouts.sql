-- no-transaction
-- Where a project's checkouts are: one per machine, `server` the one reagent runs on (it may have none there).
-- projects.path moves here. SQLite can't drop a unique column, so projects is made anew; dropping the old one
-- would delete every task, rule, … through `on delete cascade`, hence without foreign keys, which can only be
-- switched off outside a transaction.
pragma foreign_keys = off;
begin immediate;
create table checkouts (
    project text not null references projects (slug) on delete cascade,
    machine text not null default 'server',
    path text not null,
    -- whether the project's secrets go to commands there (another machine's; the server's always get them)
    secrets boolean not null default false,
    created integer not null default (unixepoch()),
    primary key (project, machine),
    unique (machine, path)
);
insert into checkouts (project, machine, path, created) select slug, 'server', path, created from projects;
create table projects_new (
    slug text primary key,
    name text not null,
    -- central | repo
    memory text not null default 'central',
    worktrees text not null default 'central',
    -- review | approve | auto
    merge text not null default 'approve',
    -- what a command no rule matches does: allow | ask | deny
    default_action text not null default 'ask',
    profile text,
    -- {tokens?, cost?, minutes?} per task, {cost?} per day
    budget text not null default '{}',
    env text not null default '{}',
    created integer not null default (unixepoch()),
    devshell text not null default 'auto',
    devshell_attr text,
    kind text,
    max_tasks integer,
    worktree_sharing text not null default 'shared',
    locking text not null default '{}',
    evaluator text not null default '{}'
);
insert into projects_new (slug, name, memory, worktrees, merge, default_action, profile, budget, env, created, devshell, devshell_attr, kind, max_tasks, worktree_sharing, locking, evaluator)
    select slug, name, memory, worktrees, merge, default_action, profile, budget, env, created, devshell, devshell_attr, kind, max_tasks, worktree_sharing, locking, evaluator from projects;
drop table projects;
alter table projects_new rename to projects;
-- A reference that points nowhere stops the upgrade here (nothing is kept of it).
create table checked (broken integer not null check (broken = 0));
insert into checked select count(*) from pragma_foreign_key_check;
drop table checked;
commit;
pragma foreign_keys = on;
