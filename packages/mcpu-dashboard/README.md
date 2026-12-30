# mcpu-dashboard

A desktop dashboard for mcpu, written in Rust with [Rune](https://github.com/anomalyco/rune).
It works from files: mcpu config files, the shared OAuth store, and the activity log.
Tool listing and tool calls run the mcpu CLI. It never depends on the mcpu daemon.
This crate is standalone. It is not part of the fynpo/npm workspace.

## Build and run

```sh
cd packages/mcpu-dashboard
cargo run            # opens the window
cargo test           # data layer, OAuth flow and headless view tests
```

### macOS app

`./bundle.sh --install` builds a release `mcpu Dashboard.app` and copies it to `~/Applications`, where Spotlight, Finder and the Dock find it.
Without `--install` it only builds `target/release/mcpu Dashboard.app`.
Apps opened from Finder get a bare `PATH`, so the app's launcher loads your login shell's `PATH` first; that is how it finds `mcpu` and `node`.
The `mcpu` processes the dashboard runs also get your login shell's environment, read once with `$SHELL -lic`, since Node needs settings such as `NODE_EXTRA_CA_CERTS`. Settings can turn this off.

`rust-toolchain.toml` pins Rust 1.99.1, the toolchain the pinned Rune rev needs.
Older cargo (1.95) cannot read Rune's workspace manifest and reports "no matching package named `rune`".

### Rune version

Every Rune crate (`rune`, `rune-kit`, `rune-http`) is pinned to one `dev` rev:
`60692252b953373ac66b1322550544fcb3999d4f`.
To bump, change the rev in all three lines of `Cargo.toml` together.

### Headless snapshots

Debug builds carry Rune's headless CLI. Fixture scenes render from a fixture home in the temp dir:

```sh
B=target/debug/mcpu-dashboard
$B --list-scenes
$B --scene tools --theme dark --snap tools.png --settle
```

Scenes: `servers`, `servers-revealed`, `servers-login`, `servers-copied`, `servers-edit-add`, `servers-edit`, `servers-edit-json`, `servers-edit-error`, `servers-delete`, `servers-notice`, `servers-unrevoked`, `configs-project`, `configs-add-error`, `settings`,
`servers-auto-refresh`, `servers-accounts`, `tools`, `tools-multiline`, `tools-json`, `tools-json-note`, `tools-jira-missing`, `tools-markdown`, `tools-code`, `tools-code-execute`, `tools-error`, `activity`, `activity-errors`.

To drive the real app, add `--realtime` and a `--script` of taps by element key:

```sh
echo '[{"t":1.0,"type":"tap","key":"auth-demo"}]' > login.json
MCPU_DASHBOARD_BROWSER=./open.sh $B --realtime --script login.json --snap live.png --at 8
```

`MCPU_DASHBOARD_BROWSER` names a program that gets the authorization URL instead of the default browser.
Point `HOME` and the `XDG_*` dirs at a scratch folder to keep such runs away from real logins.

## Config picker

The sidebar has the views on top and the config picker below. It lists mcpu configs grouped as User, Projects and Files. Picking one makes it the active config.

- Each group header shows its count and collapses the group. The toggle at the top shrinks the sidebar to a rail of view icons. Both states are saved.

- A **target** is the user config, a project dir with `.config/mcpu/config.json` or `config.local.json`, or a config file.
- Its **sources** are the files mcpu would load, highest priority first: the `--config` file, the project's `config.local.json` and `config.json`, then `$XDG_CONFIG_HOME/mcpu/config.json`.
- Targets come from the user config, a scan of the scan folders, and the recent list. Targets with the same sources show once.
- The scan runs off the UI thread. It goes 4 levels deep, skips `node_modules`, `.git`, `target`, `dist` and hidden dirs other than `.config`, and stops after 20,000 dirs.
- **Add** takes a typed folder or file path. **Browse…** opens the native picker. **Refresh** rescans, re-reads the active config and probes its servers again.
- The active config's files are re-read when one changes, appears or goes away (checked about once a second), and right before each login. If the selected tool server's entry changed, its tools are listed again.
- Settings live in `$XDG_CONFIG_HOME/mcpu/dashboard.json` as `{ scanFolders, recent, mcpu?, toolTimeoutSecs?, loginShellEnv?, autoRefresh?, autoRefreshServers?, sidebarCollapsed?, collapsedGroups? }`. A file that fails to parse is left alone and nothing is saved.

## Views

### Servers & auth

- The active target's servers, merged like the CLI (`packages/mcpu-cli/src/config.ts`): lower-priority files first, and a higher one replaces an entry by name.
- A file that fails to parse or validate adds nothing, as in the CLI, and shows as an error callout.
- `enabled: false` skips an entry but leaves a lower-priority entry of the same name, as in the CLI.
- Header and env values are masked by default. **Show secrets** reveals them.
- HTTP servers get OAuth controls unless they set a credential header (`authorization`, `proxy-authorization`, `cookie`, `x-api-key`, `api-key`, `x-auth-token`, `x-access-token`). Websocket and stdio servers have none.
- Status comes from `oauth.json`, re-read when it changes. Login is cancellable and shows the authorization URL while it waits.
- A server with `account` or `profiles` shows its account's name. Each other account its profiles use gets a row with the profile names, status and its own controls. Status filters match when any of the logins does.
- A server not logged in gets an auth probe off the UI thread, cached per URL for the session. It GETs RFC 9728 resource metadata (path-aware, then root). Without it, it POSTs an unauthenticated `initialize` with a 5 s limit and reads only the status.
- Probe results: metadata or a 401 shows **Log in**; a 2xx shows **No login needed**; a network error shows **Unreachable** with **Retry** and still offers **Log in**. Other statuses offer **Log in**. Probes never send stored tokens or configured headers.

### Editing servers

- **Add server** opens a form: name, transport (stdio, http or websocket), and that transport's fields. Env and headers are rows to add and remove. Http servers can set a fixed OAuth client.
- **Edit** opens the same form on an entry, rename included. **JSON** edits the entry as the file holds it. Fields the form does not show, such as `account` and `profiles`, are kept.
- A rename moves the server's OAuth logins, one per saved URL and account, and their auto-refresh choices to the new name. A login the new name already has is kept.
- A new server goes to the user config (`$XDG_CONFIG_HOME/mcpu/config.json`) unless another file of the active config is picked. An edit or delete writes the file the entry came from.
- **Delete** asks first. It does not touch the server's OAuth login.
- Each save checks the entry the way loading does, and writes nothing when it fails.
- Writes keep every other key, settings included, in order. The file is written as 2-space JSON, so its own formatting is not kept.
- The old file is copied to `<file>.bak`, then a temp file is renamed over it. The file keeps its mode; a new file is 0600.
- A file changed on disk since the editor opened is not written. The servers reload, and saving again writes.

### Selecting and copying text

Read-only content can be selected and copied: server names, URLs and commands, paths, login status lines, errors, tool names and docs, results and activity rows.
Buttons, chips and labels are not selectable. Masked secrets stay masked until **Show secrets** is on.
Errors, server URLs and commands, login URLs and tool results also have a **Copy** button.

### Tool browser

- Schemas come from `mcpu [--config=<file>] --json info <server>`. `tools --json` has no schemas.
- Calls run `mcpu [--config=<file>] --json call <server> <tool> --<key>:object=<json> ...`. The `:object` type makes the CLI `JSON.parse` each value, so any JSON value passes through.
- The CLI runs in the project dir for project targets and in `$HOME` otherwise. File targets add `--config=<path>`.
- `mcpu` comes from `PATH` unless Settings names another program.
- Listing and calls time out after 120 s by default (Settings, `toolTimeoutSecs`) and have **Cancel**. mcpu runs in its own process group. On timeout or cancel the group gets SIGTERM, then SIGKILL after 2 s, so the stdio servers mcpu started stop too.
- The form covers string, number, integer, boolean and enum properties. Other schemas fall back to a JSON textarea.
- A tool doc over 12 lines starts collapsed to its start (up to the first code block or 12 lines), with **Show more** / **Show less**, so the form stays in view.
- http(s) links in tool and parameter docs open in the default browser (`MCPU_DASHBOARD_BROWSER` overrides it, as for login). Other link schemes show as plain text.
- String fields are multi-line: Return adds a line and the box grows to 12 lines. The value goes to the CLI as one JSON string, `\n` included. The JSON box is monospace.
- Run checks required parameters in both modes: absent, `null` and blank strings count as missing. **Use form** carries JSON edits back into the fields; JSON the fields cannot hold (invalid, unknown keys, nested values) stays in JSON mode with the reason.

### Activity

Tails `$XDG_STATE_HOME/mcpu/activity.jsonl` (default `~/.local/state/mcpu`), about once a second.
It follows rotation to `activity.1.jsonl` by inode, holds back a partial last line, and keeps the last 1000 events.
Filters by server and type.

## OAuth

Native Rust, following the shared contract in `notes/dashboard-plan.md`. The CLI implements the same store in `packages/mcpu-cli/src/oauth-store.ts`.

- Discovery: an unauthenticated probe of the server; a 401's `resource_metadata` and `scope` hints win. Then RFC 9728 (path-aware, then root) and RFC 8414 with OpenID fallback. Without metadata, `/authorize`, `/token` and `/register` at the issuer are assumed.
- Client: configured `oauth.clientId`, else the hosted `https://mcpu.pages.dev/oauth/client.json` when the server sets `client_id_metadata_document_supported` and the redirect is the default, else a saved registration for the same issuer and redirect, else RFC 7591 registration.
- PKCE S256, `state`, `resource` (the server URL without fragment), redirect `http://127.0.0.1:47613/callback` unless configured. The loopback listener binds before the browser opens.
- Scope: configured, else the server's advertised scopes, else none.
- **Refresh** shows when tokens expired. **Log out** revokes (RFC 7009) when the server has a revocation endpoint, then clears the entry. If the server did not revoke it, a warning says the login may still be valid. It clears every entry with the server's name and the same account, whatever the URL, as the CLI does. Other accounts stay logged in.
- A login saved under a URL the config no longer uses shows on the server's card as stale, with **Log out**. So does a login of an account the config no longer uses.
- A server has one login per account: its own, then each account its `profiles` name. The first use of an account, in that order, decides its `oauth` client.
- **Refresh logins automatically** (Settings, `autoRefresh`, on by default) refreshes a login within 5 minutes of expiry, or once expired, while the dashboard runs. Each logged-in server card has its own switch, saved by store key in `autoRefreshServers`; it overrides the default.
- An automatic refresh reads the entry again under the store lock first, so a refresh the CLI already did (with a rotated refresh token) is not repeated. One refresh runs per login at a time, at most one a minute. After a failure it waits 5 minutes and shows the error on the card instead of a notice.
- After login, refresh and logout, each live daemon in `$XDG_DATA_HOME/mcpu/daemon.*.json` gets `POST /api/daemon/_reload`. Failures are ignored.
- HTTPS uses the OS TLS stack through `native-tls`. Redirects are not followed.

### Store

- `$XDG_CONFIG_HOME/mcpu/oauth.json`: non-secret state per `<server>@<normalizedUrl>`, or `<server>@<normalizedUrl> <account>` for a named account.
- `$XDG_CONFIG_HOME/mcpu/oauth-secrets.json`: `{ tokens, clientSecret? }` per key. A file with group or other access is refused with a `chmod 600` hint.
- Both are 0600 in a 0700 dir, written atomically (temp file and rename), one entry at a time. Malformed files read as empty, like the CLI.
- URLs are normalized like WHATWG `new URL(u).toString()` through the `url` crate.
- `tests/fixtures/cli-store` holds a pair the CLI's store wrote; a test checks Rust reads it and writes the same shape.

## Layout

- `src/targets.rs`, `src/scan.rs`, `src/settings.rs`: config targets and their sources, the folder scan, and `dashboard.json`.
- `src/config.rs`: config parsing and merging, and the credential-header rule.
- `src/oauth/`: the flow (`mod.rs`), the store (`store.rs`), and tests against a mock authorization server.
- `src/net.rs`: blocking HTTP over `rune-http` with native TLS.
- `src/cli.rs`: locating mcpu, building its arguments, running it with a timeout and cancel, and parsing its output.
- `src/probe.rs`: the per-server auth probe.
- `src/activity.rs`: the activity log tail.
- `src/notify.rs`: the daemon reload notice.
- `src/state.rs`: app state; jobs run on background threads and land in `poll`.
- `src/fixtures.rs`: the fixture home, fake CLI and fake OAuth for tests and scenes.
- `src/form.rs`, `src/format.rs`: schema form, masking and times.
- `src/views/`: one file per view.
- `assets/`: the app icon. `icon.svg` is the master on the macOS icon grid, `icon-small.svg` the simpler 16 and 32 px version. `icon-512.png` is the Dock icon `main` sets at startup, and `mcpu.icns` is for an app bundle. Render the PNGs from the SVGs with a browser (ImageMagick drops the gradients and shadows), then build the `.icns` with `iconutil`.
