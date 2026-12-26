-- The machine a task works on (its project's checkout there).
alter table tasks add column machine text not null default 'server';
-- Persistent worktrees: each on one machine, a name unique per project and machine. Nothing references the table.
create table persistent_worktrees_new (
    project text not null references projects (slug) on delete cascade,
    machine text not null default 'server',
    name text not null,
    path text not null,
    branch text not null,
    base text not null,
    -- shared, exclusive, or null: the project's worktree_sharing
    sharing text,
    -- recorded as git had it (removing it only forgets it, unless asked to delete)
    adopted integer not null default 0,
    created integer not null default (unixepoch()),
    primary key (project, machine, name)
);
insert into persistent_worktrees_new (project, name, path, branch, base, sharing, adopted, created)
    select project, name, path, branch, base, sharing, adopted, created from persistent_worktrees;
drop table persistent_worktrees;
alter table persistent_worktrees_new rename to persistent_worktrees;
