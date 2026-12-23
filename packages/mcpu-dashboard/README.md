# mcpu-dashboard

A desktop dashboard for the mcpu daemon, written in Rust with [Rune](https://github.com/anomalyco/rune).
It is a client of the daemon's REST API and never talks to MCP servers itself.
This crate is standalone. It is not part of the fynpo/npm workspace.

## Build and run

```sh
cd packages/mcpu-dashboard
cargo run            # opens the window
cargo test           # data layer and headless view tests
```

`rust-toolchain.toml` pins Rust 1.99.1, the toolchain the pinned Rune rev needs.
Older cargo (1.95) cannot read Rune's workspace manifest and reports "no matching package named `rune`".

### Rune version

Every Rune crate (`rune`, `rune-kit`, `rune-http`) is pinned to one `dev` rev:
`60692252b953373ac66b1322550544fcb3999d4f`.
To bump, change the rev in all three lines of `Cargo.toml` together.

### Headless snapshots

Debug builds carry Rune's headless CLI. Fixture scenes render without a daemon:

```sh
B=target/debug/mcpu-dashboard
$B --list-scenes
$B --scene tools --theme dark --snap tools.png --settle
$B --scene servers --tree servers.json --settle
```

Scenes: `servers`, `servers-revealed`, `configs-project`, `configs-add-error`, `settings`, `daemons`, `tools`, `tools-json`, `tools-not-connected`,
`activity`, `activity-errors`, `legacy`, `legacy-activity` (`legacy` plays a daemon without the new endpoints).

To snapshot a real daemon, add `--realtime` so discovery runs, and `--script` to click through:

```sh
echo '[{"t":1.0,"type":"tap","key":"tab-activity"}]' > act.json
$B --realtime --script act.json --snap live.png --at 4
```

## Finding daemons

The dashboard reads `$XDG_DATA_HOME/mcpu/daemon.<ppid>-<pid>.json` (default `~/.local/share/mcpu`).
It drops files whose pid is dead and talks to `http://127.0.0.1:<port>`.
The first daemon is used. **Select** on the Daemons tab picks another.

## Config picker

The sidebar lists mcpu configs grouped as User, Projects and Files. Picking one makes it the active config.
It does not yet change where the views get their data.

- A **target** is the user config, a project dir with `.config/mcpu/config.json` or `config.local.json`, or a config file.
- Its **sources** are the files mcpu would load, highest priority first: the `--config` file, the project's `config.local.json` and `config.json`, then `$XDG_CONFIG_HOME/mcpu/config.json`.
- Targets come from the user config, a scan of the scan folders, and the recent list. Targets with the same sources show once.
- The scan runs off the UI thread. It goes 4 levels deep, skips `node_modules`, `.git`, `target`, `dist` and hidden dirs other than `.config`, and stops after 20,000 dirs.
- **Add** takes a typed folder or file path. **Browse…** opens the native picker. Added and picked targets go to the recent list.
- The Settings tab shows the active config's files and edits the scan folders (default `~/dev`).
- Settings live in `$XDG_CONFIG_HOME/mcpu/dashboard.json` as `{ scanFolders, recent }`. A file that fails to parse is left alone and nothing is saved.

## Views and the endpoints they use

| View | Endpoints |
| --- | --- |
| Servers & auth | `GET /api/servers`, `GET /api/auth`, `POST /api/auth/:server/_login`, `POST /api/auth/:server/_logout` |
| Daemons & connections | `GET /api/daemon` (each daemon), `GET /api/connections`, `DELETE /api/connections/:id` |
| Tool browser | `GET /api/servers/:server/tools`, `POST /api/servers/:server/connections`, `POST /api/servers/:server/tools/:tool/_execute` |
| Logs & activity | `GET /api/activity?after=<seq>&limit=500`, polled about once a second |

- Header and env values are masked by default. **Show secrets** reveals them.
- Login runs the interactive OAuth flow on the daemon's machine, so the browser opens there.
- The tool form covers string, number, integer, boolean and enum properties. Other schemas fall back to a JSON textarea.
- A daemon without `/api/auth` or `/api/activity` answers with Express's HTML 404. The dashboard shows "not available on this daemon version" and stops polling.

## Layout

- `src/discovery.rs`: daemon file discovery and pid checks.
- `src/targets.rs`, `src/scan.rs`, `src/settings.rs`: config targets and their sources, the folder scan, and `dashboard.json`.
- `src/api.rs`: response types, envelope parsing, the `Api` trait, and `HttpApi` (over `rune-http`).
- `src/fixtures.rs`: `FakeApi` for tests and scenes.
- `src/state.rs`: app state; requests run on background threads and land in `poll`.
- `src/activity.rs`, `src/form.rs`, `src/format.rs`: activity merge, schema form, masking and times.
- `src/views/`: one file per view.
