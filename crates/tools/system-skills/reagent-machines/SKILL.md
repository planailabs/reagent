---
name: reagent-machines
description: Tasks on the person's other machines (a laptop) through reagent-local - checkouts per machine, what is there and what stays on the server, waiting while it's away, starting work on another machine, setting a machine up.
---

# Machines

reagent runs on a server. The person may connect their other machines (a
laptop, a workstation): `reagent-local` there connects out to reagent and
serves the machine. A project then has a **checkout** per machine; a task
works on one of them (`server` unless it says otherwise).

## Working on another machine

Your first message says so (`Machine: laptop`). Then:

- **There**: `fs.*`, `shell.*`, `pty.*`, `git.*`, the checkout's AGENTS.md,
  rules and skills, your scratchpad, your worktrees. Paths are that machine's.
  Job and terminal ids carry its name (`laptop:j12`).
- **On the server**: reagent's memory, settings, triggers, services. Reach
  the memory with the `memory.*` tools, not with files.
- A skill of the server's is copied into your scratchpad when you load it, so
  its scripts run there.
- The project's **secrets** reach your commands only if the person switched
  that on for this checkout; the context names them when they do.
- The machine's owner limits what you may touch there (registered folders,
  denied paths and commands). An error saying it's denied on this machine is
  final: tell the person, don't work around it.
- It's the person's own computer, with their own files and logins: be careful.

**It may be away** (asleep, offline). A call then waits and goes on when it's
back; commands already running there go on meanwhile and their ends are heard
later. If a call says a change *may or may not have been made*, look (read the
file, `git log`) before doing it again.

## Subtasks

A subtask in the same project works on your machine. `tasks.task_spawn(machine:
"server")` (or another one its project has a checkout on) starts it elsewhere;
the person is always asked first. Branches don't travel by themselves: push and
fetch.

## Setting one up (the person)

1. In reagent's settings, **machines**: add one (or `reagent machine add
   laptop`); its token is shown once.
2. On the machine: `reagent-local login https://<reagent>`, then in the
   project's folder `reagent-local add --project <id>`.
3. `reagent-local serve` (or `reagent-local install`, to have it always run).

The project's settings list its checkouts, and whether secrets go there. What
only runs on the server: triggers, services, git sync, a memory kept in the repo.

`reagent-local` alone, in a project's folder there, is a terminal interface:
the project's tasks, their conversations, answering what they wait for. A task
started from it is told to work in the checkout as it is.
