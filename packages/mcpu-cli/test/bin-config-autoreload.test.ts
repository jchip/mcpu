import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, renameSync, rmSync, symlinkSync, readdirSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';

// Long-running mcpu servers pick up config file edits on the next command, without `reload`.
const fixture = join(__dirname, 'fixtures', 'whoami-server.mjs');
const whoami = (tag: string) => ({ command: process.execPath, args: [fixture, tag] });

describe('config auto-reload in long-running servers', () => {
  let root: string;
  let env: Record<string, string>;
  let projectConfig: string;
  let userTarget: string;

  beforeEach(() => {
    root = mkdtempSync(join(tmpdir(), 'mcpu-autoreload-bin-'));
    env = {
      ...(process.env as Record<string, string>),
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_STATE_HOME: join(root, 'state'),
      XDG_CACHE_HOME: join(root, 'cache'),
      XDG_DATA_HOME: join(root, 'data'),
    };
    // User config is a symlink to a file elsewhere, like a dotfiles repo
    mkdirSync(join(root, 'config', 'mcpu'), { recursive: true });
    userTarget = join(root, 'dotfiles.json');
    writeFileSync(userTarget, JSON.stringify({ stay: whoami('stay') }));
    symlinkSync(userTarget, join(root, 'config', 'mcpu', 'config.json'));
    // Project config in the server's cwd
    mkdirSync(join(root, '.config', 'mcpu'), { recursive: true });
    projectConfig = join(root, '.config', 'mcpu', 'config.json');
    writeFileSync(projectConfig, JSON.stringify({ who: whoami('v1') }));
  });

  afterEach(() => {
    rmSync(root, { recursive: true, force: true });
  });

  // Save like the dashboard does: write a temp file, then rename over the config
  function saveProjectConfig(data: unknown) {
    const temp = `${projectConfig}.tmp`;
    writeFileSync(temp, JSON.stringify(data));
    renameSync(temp, projectConfig);
  }

  async function runScenario(call: (server: string) => Promise<{ args: string[]; pid: number }>) {
    const who1 = await call('who');
    const stay1 = await call('stay');
    expect(who1.args).toEqual(['v1']);

    // Changed server restarts with the new config; unchanged server keeps its connection
    saveProjectConfig({ who: whoami('v2') });
    const who2 = await call('who');
    expect(who2.args).toEqual(['v2']);
    expect(who2.pid).not.toBe(who1.pid);
    expect((await call('stay')).pid).toBe(stay1.pid);

    // Nothing changed: same connections
    expect((await call('who')).pid).toBe(who2.pid);

    // Edit the symlink target to add a server
    writeFileSync(userTarget, JSON.stringify({ stay: whoami('stay'), added: whoami('added') }));
    expect((await call('added')).args).toEqual(['added']);
    expect((await call('stay')).pid).toBe(stay1.pid);
  }

  describe('mcpu-mcp (stdio)', () => {
    let client: Client;

    afterEach(async () => {
      await client?.close();
    });

    it('uses edited config on the next call', async () => {
      const transport = new StdioClientTransport({
        command: process.execPath,
        args: [join(__dirname, '..', 'bin', 'mcpu-mcp.mjs')],
        cwd: root,
        env,
        stderr: 'ignore',
      });
      client = new Client({ name: 'test', version: '1.0.0' });
      await client.connect(transport);

      await runScenario(async (server) => {
        const result: any = await client.callTool({ name: 'mux', arguments: { argv: ['call', server, 'whoami'] } });
        expect(result.isError).toBeFalsy();
        return JSON.parse(result.content[0].text);
      });
    }, 60000);
  });

  describe('mcpu-daemon', () => {
    let daemon: ChildProcess;
    let port: number;

    afterEach(async () => {
      if (!daemon || daemon.exitCode !== null) return;
      const exited = new Promise(r => daemon.once('exit', r));
      if (port) {
        await fetch(`http://127.0.0.1:${port}/api/daemon/_shutdown`, { method: 'POST' }).catch(() => {});
      }
      const timer = setTimeout(() => daemon.kill(), 5000);
      await exited;
      clearTimeout(timer);
    });

    async function waitForPort(): Promise<number> {
      const dir = join(root, 'data', 'mcpu');
      for (let i = 0; i < 200; i++) {
        const file = (() => { try { return readdirSync(dir).find(f => f.startsWith('daemon.')); } catch { return undefined; } })();
        if (file) return JSON.parse(readFileSync(join(dir, file), 'utf-8')).port;
        await new Promise(r => setTimeout(r, 50));
      }
      throw new Error('daemon did not start');
    }

    it('uses edited config on the next call', async () => {
      daemon = spawn(process.execPath, [join(__dirname, '..', 'bin', 'mcpu-daemon.mjs'), '--new'], {
        cwd: root,
        env,
        stdio: 'ignore',
      });
      port = await waitForPort();

      await runScenario(async (server) => {
        const response = await fetch(`http://127.0.0.1:${port}/cli`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ argv: ['call', server, 'whoami'], cwd: root }),
        });
        const result = await response.json();
        expect(result.success).toBe(true);
        return JSON.parse(result.output);
      });
    }, 60000);
  });
});
