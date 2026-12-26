-- Where the person is signed in outside a browser (reagent-local's terminal interface): a token each, acting as them (only its sha256 is kept).
create table devices (
    name text primary key,
    hash text not null unique,
    created integer not null default (unixepoch()),
    last_used integer
);
