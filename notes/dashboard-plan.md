# mcpu dashboard

A native desktop dashboard for mcpu, written in Rust with [Rune](https://github.com/anomalyco/rune).
It lives in `packages/mcpu-dashboard` as a Cargo crate. It is a client of the mcpu daemon REST API and never talks to MCP servers itself.

## Finding daemons

Each daemon writes `$XDG_DATA_HOME/mcpu/daemon.<ppid>-<pid>.json` (default `~/.local/share/mcpu`).
The file holds `{ pid, ppid, port, startTime }`; `ppid` 0 means a shared daemon.
The dashboard lists these files, drops ones whose pid is dead, and talks to `http://127.0.0.1:<port>`.

## Views

1. **Servers & auth**: configured servers, type, URL or command, OAuth state. Log in and log out buttons.
2. **Daemons & connections**: running daemons with uptime, live connections per server, disconnect.
3. **Tool browser**: tools per server with schemas, plus a form to run a tool and show the result.
4. **Logs & activity**: recent tool calls, errors, stderr lines, connects and disconnects.

Header values and env values can hold secrets. The dashboard masks them by default.

## Daemon API

Existing (responses use the `successResponse` envelope in `src/daemon/server.ts`):

- `GET /api/daemon`, `POST /api/daemon/_shutdown`
- `GET /api/servers`, `GET /api/servers/:server`
- `GET|POST /api/servers/:server/connections`, `GET|DELETE /api/servers/:server/connections/:id`
- `GET /api/connections`, `GET|DELETE /api/connections/:id`
- `GET /api/servers/:server/tools`, `GET /api/servers/:server/tools/:tool`
- `POST /api/servers/:server/tools/:tool/_execute`

New, added for the dashboard:

- `GET /api/auth` → `[{ server, url, loggedIn, scope?, expiresAt?, updatedAt? }]` for HTTP servers. Never returns tokens.
- `POST /api/auth/:server/_login` → runs the interactive OAuth flow on the daemon's machine. Returns the same item shape.
- `POST /api/auth/:server/_logout` → revokes the token when the server supports it, then deletes the saved entry.
- `GET /api/activity?after=<seq>&limit=<n>` → `{ events: [...], lastSeq }` from an in-memory ring buffer (last 1000).
  Event: `{ seq, ts, type: "call"|"error"|"stderr"|"connect"|"disconnect", server, tool?, connectionId?, durationMs?, ok?, message? }`.

CLI counterparts: `mcpu auth --list [--json]` and `mcpu auth --logout <server>`.

## Polling

The dashboard polls `/api/activity` with `after=lastSeq` about once a second, and the other views on focus or refresh.
Streaming can replace polling later if it is too slow.

## Config selection

The dashboard is organized around mcpu configs. Picking a config attaches to a daemon running with it, or starts one.

### What a config is

mcpu merges up to 4 files: `--config <file>`, `<dir>/.config/mcpu/config.local.json`, `<dir>/.config/mcpu/config.json`, and the user config `$XDG_CONFIG_HOME/mcpu/config.json`.
A dashboard **target** is one of:

- `user`: no project, start dir is `$HOME`.
- `project <dir>`: a directory holding `.config/mcpu/config.json` or `config.local.json`.
- `file <path>`: an explicit config file, passed as `--config`.

A target's **sources** are the existing files from that list, in priority order, as absolute paths.
A daemon matches a target when its reported `configSources` equals the target's sources.

### Where targets come from

1. The user config.
2. Running daemons: each reports `cwd`, `configFile` and `configSources`.
3. Scanned folders: settable, default `~/dev`, depth 4, skipping `node_modules`, `.git`, `target`, `dist` and hidden dirs other than `.config`.
4. Recent list: targets opened before, plus ones added by path or file picker.

Dashboard settings (scan folders, recent targets) live in `$XDG_CONFIG_HOME/mcpu/dashboard.json`.

### Daemon changes

- `daemon.<ppid>-<pid>.json` and `GET /api/daemon` gain `cwd`, `configFile` (or null) and `configSources` (absolute paths of files actually loaded, highest priority first).
- `mcpu-daemon` can be started detached by the dashboard for a target: working dir = project dir (or `$HOME` for user), plus `--config <path>` for a file target.
  Such a daemon outlives the dashboard, and several can run at once, one per target.
- The dashboard finds the new daemon by polling the daemon files for one whose `configSources` match, with a timeout.
