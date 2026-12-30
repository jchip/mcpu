# mcpu dashboard

A native desktop dashboard for mcpu, written in Rust with [Rune](https://github.com/anomalyco/rune).
It lives in `packages/mcpu-dashboard` as a Cargo crate.

## Principles

- The dashboard works from files only: mcpu config files, the OAuth metadata and secrets files, and the activity log.
- It never depends on the mcpu daemon. When a daemon happens to run, the dashboard notifies it after changing config or tokens. That is best effort, and failures are ignored.
- OAuth is native Rust in the dashboard. The CLI keeps its own TypeScript implementation. Both read and write the same store (below), so a login done in one works in the other.
- Tool listing and tool calls run the mcpu CLI (`mcpu tools|call ... --json`) in the selected config's directory.

## Config selection

mcpu merges up to 4 files: `--config <file>`, `<dir>/.config/mcpu/config.local.json`, `<dir>/.config/mcpu/config.json`, and the user config `$XDG_CONFIG_HOME/mcpu/config.json`.
A dashboard **target** is one of:

- `user`: no project, start dir is `$HOME`.
- `project <dir>`: a directory holding `.config/mcpu/config.json` or `config.local.json`.
- `file <path>`: an explicit config file, passed as `--config`.

A target's **sources** are the existing files from that list, in priority order, as absolute paths. Targets with equal sources are the same.

Targets come from the user config, scanned folders (settable, default `~/dev`, depth 4, skipping `node_modules`, `.git`, `target`, `dist` and hidden dirs other than `.config`), and a recent list (plus add by path).
Dashboard settings live in `$XDG_CONFIG_HOME/mcpu/dashboard.json`.

## Views

1. **Servers & auth**: the selected target's merged servers, read from its config files. OAuth state per HTTP server, with log in and log out. Header and env values are masked by default.
2. **Tool browser**: tools and schemas from `mcpu tools <server> --json`, a form per tool, run through `mcpu call ... --json`.
3. **Activity**: tails the activity log written by mcpu CLI runs.

## OAuth store (shared contract)

Secrets and non-secret state live in two owner-only files, so status can be shown without reading secrets.
The OS keychain is not used: macOS prompts once per app and again for every unsigned build, and the CLI and dashboard are separate apps.
The old `$XDG_CONFIG_HOME/mcpu/data.json` is no longer read or written. Existing logins there need a new `mcpu auth`.

### Secrets file

- `$XDG_CONFIG_HOME/mcpu/oauth-secrets.json`, mode 0600, written atomically (temp file + rename), per-entry read-modify-write.
- Shape: `{ "version": 1, "entries": { "<serverName>@<normalizedUrl>": { "tokens": OAuthTokens, "clientSecret"?: string } } }`.
- The URL is normalized by WHATWG URL parsing (`new URL(u).toString()`). `OAuthTokens` uses the OAuth wire names (`access_token`, `token_type`, `refresh_token`, `expires_in`, `scope`).
- Readers refuse a file whose mode allows group or other access, with a message telling the user to `chmod 600` it.

### Metadata file

`$XDG_CONFIG_HOME/mcpu/oauth.json`, mode 0600, written atomically (temp file + rename). Shape:

```json
{
  "version": 1,
  "servers": {
    "<serverName>@<normalizedUrl>": {
      "server": "figma",
      "serverUrl": "https://mcp.example.com/mcp",
      "issuer": "https://auth.example.com",
      "clientId": "abc or https://mcpu.pages.dev/oauth/client.json",
      "clientIdIssuedAt": 1767225600,
      "redirectUri": "http://127.0.0.1:47613/callback",
      "scope": "mcp:connect",
      "tokenEndpointAuthMethod": "none",
      "loggedIn": true,
      "tokensExpireAt": "2026-12-24T00:00:00.000Z",
      "updatedAt": "2026-12-23T23:00:00.000Z"
    }
  }
}
```

Writers update only their own entry: read the file, change one key, write it back atomically.
`issuer` is the authorization server the client and tokens belong to. The MCP SDK rejects tokens without it, so the CLI adds it back from metadata on load. Secrets never carry it.
On logout, an entry whose secrets held a `clientSecret` also drops `clientId`, since the ID is useless without its secret.
`loggedIn` is true when the secrets file holds tokens for that entry. Logout deletes the secrets entry, sets `loggedIn` false, and drops `tokensExpireAt`.
Logging out a server clears every entry with its `server` name and account (below), whatever the URL, so a login saved before a URL change is not left behind.

### Accounts and profiles

By default a server has one login, shared by every session, assistant and the dashboard.
An http server entry can name another login with `account`, and offer more through `profiles`:

```json
"atlassian": {
  "url": "https://mcp.example.com/mcp",
  "account": "work",
  "profiles": {
    "codex": { "account": "ro", "oauth": { "clientId": "abc", "scope": "read" } }
  }
}
```

- `mcpu-mcp --profile codex` or `mcpu --profile codex ...` uses that profile's `account`. Its `oauth`, when set, replaces the server's whole `oauth`. Servers without that profile keep their own `account`.
- A profile that no loaded server has is an error, so a typo can't fall back to a broader login.
- Account and profile names match `^[A-Za-z0-9._@+-]{1,64}$`. `account` is required in a profile. A bad value makes the entry invalid, like any other bad field. Only http servers have these fields.
- The account `default` means no account.
- An account is one login with one OAuth client. Profiles with different `oauth` need different accounts, since a refresh token only works with the client that got it.
- The entry key is `<serverName>@<normalizedUrl>` without an account, and `<serverName>@<normalizedUrl> <account>` with one. The space can't appear in a normalized http URL.
- A metadata entry with an account also has `"account": "<account>"`. The refresh lock id comes from the full key.
- Logout clears every entry with the same `server` and the same account, whatever the URL. Other accounts stay logged in.
- A login is stale when its account is one the server uses but its URL is not the configured one.
- Profiles prevent mistakes. They are not a security boundary: any process of the same OS user can read the secrets file.

### Write lock

Both files share one lock, so CLI and dashboard writes can't lose each other's changes.

- Path: `$XDG_CONFIG_HOME/mcpu/oauth.lock`, created exclusively (`O_CREAT|O_EXCL`, mode 0600) with content `{"pid":<pid>,"ts":<epoch ms>}`.
- Hold it only around a read-modify-write of `oauth.json` and/or `oauth-secrets.json`. Never hold it across network calls.
- If the file exists, it is stale when its pid is not alive or its `ts` is over 30 s old. A stale lock is removed and acquisition retries.
- Retry every 25 ms for up to 5 s, then fail with an error that names the lock file.
- Release removes the file only if its content is still ours.

### Refresh lock

Every CLI session and the dashboard share one login per server and account. Many providers rotate refresh tokens, and some revoke the whole login when a spent one is reused. So only one process may refresh a login at a time.

- Path: `$XDG_CONFIG_HOME/mcpu/oauth-refresh-<id>.lock`. `<id>` is the first 16 hex characters of the SHA-256 of the entry key. Content, stale check and release work like `oauth.lock`.
- It may be held across network calls. It is stale after 120 s, and waiters give up after 60 s.
- Refresh: take the lock, read the entry again, and use its tokens if another process already refreshed. Otherwise refresh and save before releasing.
- Login takes it to save. Logout takes it to revoke and clear, so a refresh in progress can't bring the login back.
- Take it before `oauth.lock`, never while holding `oauth.lock`.
- Running CLI sessions read the tokens from disk for each request, so they see a refresh, new login or logout by another process.

### OAuth flow (both implementations)

- Discovery: protected resource metadata (RFC 9728) from the server, then authorization server metadata (RFC 8414, falling back to OpenID discovery).
- Client: a configured `oauth.clientId` wins. Otherwise use the hosted client ID `https://mcpu.pages.dev/oauth/client.json` when the server sets `client_id_metadata_document_supported`. Otherwise use dynamic registration (RFC 7591), and reuse a saved registration for the same issuer.
- Authorization code with PKCE (S256), `state`, `resource` set to the server URL, redirect `http://127.0.0.1:47613/callback` unless configured.
- Scope: configured scope, else the server's advertised scopes, else none.
- Refresh with the refresh token when expired. Revoke (RFC 7009) on logout when the server advertises a revocation endpoint.

## Activity log

Each mcpu CLI run appends events to `$XDG_STATE_HOME/mcpu/activity.jsonl` (default `~/.local/state/mcpu`).
One JSON object per line, `ts` in epoch milliseconds: `{ ts, pid, cwd, type: "call"|"error"|"stderr"|"connect"|"disconnect", server, tool?, durationMs?, ok?, message? }`.
The file rotates to `activity.1.jsonl` at 5 MB. The dashboard tails it.

## Daemon notification

After the dashboard changes a config file or OAuth state, it lists `$XDG_DATA_HOME/mcpu/daemon.*.json` and sends each live daemon `POST http://127.0.0.1:<port>/api/daemon/_reload` (no body).
Daemons then pick up new config and read tokens from the store on their next connect.
