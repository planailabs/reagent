-- An added MCP server signed in to with OAuth: its client (none: registered when signing in), JSON.
alter table mcp_servers add column oauth text;
