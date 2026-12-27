import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, symlinkSync, renameSync, statSync, utimesSync, unlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { ConfigDiscovery } from '../src/config.js';
import { executeCommand, reloadConfigsIfChanged } from '../src/core/executor.js';

// Fake pool that tracks which connections are open
function fakePool(servers: string[]) {
  const open = new Set(servers);
  return {
    open,
    listConnections: () => [...open].map((server, i) => ({ id: i + 1, server, connId: undefined, status: 'connected' })),
    disconnect: vi.fn(async (server: string) => {
      open.delete(server);
      return null;
    }),
  };
}

describe('config auto-reload', () => {
  let root: string;
  let userConfig: string;
  let projectDir: string;
  let savedXdg: string | undefined;

  const write = (file: string, data: unknown) => writeFileSync(file, JSON.stringify(data));

  beforeEach(() => {
    root = mkdtempSync(join(tmpdir(), 'mcpu-autoreload-'));
    savedXdg = process.env.XDG_CONFIG_HOME;
    process.env.XDG_CONFIG_HOME = join(root, 'config');
    mkdirSync(join(root, 'config', 'mcpu'), { recursive: true });
    userConfig = join(root, 'config', 'mcpu', 'config.json');
    write(userConfig, { stay: { command: 'stay-cmd' }, edit: { command: 'edit-cmd', args: ['v1'] } });
    projectDir = join(root, 'project');
    mkdirSync(join(projectDir, '.config', 'mcpu'), { recursive: true });
  });

  afterEach(() => {
    if (savedXdg === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = savedXdg;
    rmSync(root, { recursive: true, force: true });
  });

  async function load(options: { configFile?: string } = {}) {
    const discovery = new ConfigDiscovery(options);
    await discovery.loadConfigs(projectDir);
    return discovery;
  }

  describe('ConfigDiscovery.hasChanged', () => {
    it('is false when no file changed', async () => {
      const discovery = await load();
      expect(discovery.hasChanged()).toBe(false);
      expect(discovery.hasChanged()).toBe(false);
    });

    it('detects an in-place edit', async () => {
      const discovery = await load();
      write(userConfig, { stay: { command: 'stay-cmd' }, edit: { command: 'edit-cmd', args: ['v2-longer'] } });
      expect(discovery.hasChanged()).toBe(true);
    });

    it('detects a temp file + rename save even with the same size and mtime', async () => {
      const discovery = await load();
      const before = statSync(userConfig);
      const temp = `${userConfig}.tmp`;
      write(temp, { stay: { command: 'stay-cmd' }, edit: { command: 'edit-cmd', args: ['v2'] } });
      utimesSync(temp, before.atime, before.mtime);
      renameSync(temp, userConfig);
      expect(statSync(userConfig).size).toBe(before.size);
      expect(discovery.hasChanged()).toBe(true);
    });

    it('follows a symlinked config to its target', async () => {
      const target = join(root, 'dotfiles-config.json');
      write(target, { stay: { command: 'stay-cmd' } });
      unlinkSync(userConfig);
      symlinkSync(target, userConfig);
      const discovery = await load();
      expect(discovery.getServerNames()).toEqual(['stay']);

      write(target, { stay: { command: 'stay-cmd' }, more: { command: 'more-cmd' } });
      expect(discovery.hasChanged()).toBe(true);
      await discovery.reload();
      expect(discovery.getServerNames()).toEqual(['stay', 'more']);
    });

    it('detects a project config appearing and disappearing', async () => {
      const discovery = await load();
      const local = join(projectDir, '.config', 'mcpu', 'config.local.json');
      write(local, { proj: { command: 'proj-cmd' } });
      expect(discovery.hasChanged()).toBe(true);

      await discovery.reload();
      expect(discovery.getServer('proj')).toBeDefined();
      expect(discovery.hasChanged()).toBe(false);

      unlinkSync(local);
      expect(discovery.hasChanged()).toBe(true);
    });

    it('detects a change to the --config file', async () => {
      const explicit = join(root, 'explicit.json');
      write(explicit, { x: { command: 'x-cmd' } });
      const discovery = await load({ configFile: explicit });
      write(explicit, { x: { command: 'x-cmd', args: ['new'] } });
      expect(discovery.hasChanged()).toBe(true);
    });
  });

  describe('reloadConfigsIfChanged', () => {
    it('does not re-read config when nothing changed', async () => {
      const discovery = await load();
      const configs = new Map(discovery.getAllServers());
      const reload = vi.spyOn(discovery, 'reload');
      const pool = fakePool(['stay', 'edit']);

      await reloadConfigsIfChanged(configs, discovery, pool as any);
      await reloadConfigsIfChanged(configs, discovery, pool as any);

      expect(reload).not.toHaveBeenCalled();
      expect(pool.disconnect).not.toHaveBeenCalled();
    });

    it('reloads once and drops only changed servers', async () => {
      const discovery = await load();
      const configs = new Map(discovery.getAllServers());
      const pool = fakePool(['stay', 'edit']);
      write(userConfig, { stay: { command: 'stay-cmd' }, edit: { command: 'edit-cmd', args: ['v2-longer'] } });

      const reload = vi.spyOn(discovery, 'reload');
      // Concurrent commands share one reload
      await Promise.all([
        reloadConfigsIfChanged(configs, discovery, pool as any),
        reloadConfigsIfChanged(configs, discovery, pool as any),
      ]);

      expect(reload).toHaveBeenCalledTimes(1);
      expect(configs.get('edit').args).toEqual(['v2-longer']);
      expect([...pool.open]).toEqual(['stay']);
      expect(discovery.hasChanged()).toBe(false);
    });
  });

  describe('reload command', () => {
    async function reload(discovery: ConfigDiscovery, configs: Map<string, any>, pool: ReturnType<typeof fakePool>) {
      return executeCommand('reload', {}, {
        connectionPool: pool as any,
        configs,
        configDiscovery: discovery,
      });
    }

    it('disconnects changed and removed servers and keeps unchanged ones', async () => {
      write(userConfig, {
        stay: { command: 'stay-cmd' },
        edit: { command: 'edit-cmd', args: ['v1'] },
        gone: { command: 'gone-cmd' },
      });
      const discovery = await load();
      const configs = new Map(discovery.getAllServers());
      const pool = fakePool(['stay', 'edit', 'gone']);

      write(userConfig, { stay: { command: 'stay-cmd' }, edit: { command: 'edit-cmd', args: ['v2'] } });
      const result = await reload(discovery, configs, pool);

      expect(result.success).toBe(true);
      expect([...pool.open]).toEqual(['stay']);
      expect(configs.get('edit').args).toEqual(['v2']);
      expect(configs.has('gone')).toBe(false);
      expect(result.output).toContain('removed server(s): gone');
      expect(result.output).toContain('changed server(s): edit');
    });

    it('reloads the project and --config files loaded at startup', async () => {
      const explicit = join(root, 'explicit.json');
      write(explicit, { x: { command: 'x-cmd' } });
      write(join(projectDir, '.config', 'mcpu', 'config.json'), { proj: { command: 'proj-cmd' } });
      const discovery = await load({ configFile: explicit });
      const configs = new Map(discovery.getAllServers());
      const pool = fakePool(['proj', 'x']);

      const result = await reload(discovery, configs, pool);

      expect(result.success).toBe(true);
      expect([...configs.keys()].sort()).toEqual(['edit', 'proj', 'stay', 'x']);
      expect(pool.disconnect).not.toHaveBeenCalled();
    });
  });
});
