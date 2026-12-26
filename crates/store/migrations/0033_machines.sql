-- The person's other machines, each served to reagent by a reagent-local with its own token (only its sha256 is kept).
create table machines (
    name text primary key,
    hash text not null unique,
    created integer not null default (unixepoch()),
    -- when it last connected
    last_seen integer
);
