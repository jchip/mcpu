import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { executeCommand } from '../../src/core/executor.ts';

const mocks = vi.hoisted(() => ({
  oauthStarted: false,
  connect: vi.fn(),
  disconnect: vi.fn(),
  loadOAuthData: vi.fn(),
  listOAuthMetadata: vi.fn(),
  logout: vi.fn(),
}));

vi.mock('../../src/client.ts', () => ({
  MCPClient: vi.fn().mockImplementation(() => ({
    connect: mocks.connect,
    disconnect: mocks.disconnect,
  })),
}));

vi.mock('../../src/oauth-store.ts', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../src/oauth-store.ts')>()),
  getOAuthSecretsPath: () => '/fake/mcpu/oauth-secrets.json',
  loadOAuthData: mocks.loadOAuthData,
  listOAuthMetadata: mocks.listOAuthMetadata,
}));

vi.mock('../../src/auth.ts', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../src/auth.ts')>()),
  logout: mocks.logout,
}));

describe('executeCommand auth', () => {
  let testDir: string;
  let configPath: string;
  let originalXdg: string | undefined;

  beforeEach(async () => {
    testDir = await mkdtemp(join(tmpdir(), 'mcpu-auth-test-'));
    originalXdg = process.env.XDG_CONFIG_HOME;
    process.env.XDG_CONFIG_HOME = join(testDir, '.config');

    configPath = join(testDir, 'config.json');
    await writeFile(configPath, JSON.stringify({
      remote: { type: 'http', url: 'https://mcp.example.test/mcp' },
      local: { command: 'local-cmd', args: [] },
    }));

    mocks.oauthStarted = false;
    mocks.connect.mockReset().mockImplementation(async () => ({
      oauthFlow: { wasStarted: () => mocks.oauthStarted },
    }));
    mocks.disconnect.mockReset().mockResolvedValue(undefined);
    mocks.loadOAuthData.mockReset().mockResolvedValue(undefined);
    mocks.listOAuthMetadata.mockReset().mockResolvedValue({});
    mocks.logout.mockReset();
  });

  afterEach(async () => {
    if (originalXdg !== undefined) {
      process.env.XDG_CONFIG_HOME = originalXdg;
    } else {
      delete process.env.XDG_CONFIG_HOME;
    }
    await rm(testDir, { recursive: true, force: true });
  });

  const runAuth = (server: string) =>
    executeCommand('auth', { server }, { config: configPath, cwd: testDir });

  it('fails when the server is not in config', async () => {
    const result = await runAuth('missing');
    expect(result.success).toBe(false);
    expect(result.exitCode).toBe(1);
    expect(result.error).toContain('not found');
  });

  it('rejects a stdio server', async () => {
    const result = await runAuth('local');
    expect(result.success).toBe(false);
    expect(result.error).toContain('not an HTTP MCP server');
    expect(mocks.connect).not.toHaveBeenCalled();
  });

  it('reports no auth required when OAuth was not triggered and nothing is saved', async () => {
    const result = await runAuth('remote');
    expect(result.success).toBe(true);
    expect(result.output).toContain('No auth required');
    expect(mocks.disconnect).toHaveBeenCalled();
  });

  it('connects with interactive auth enabled', async () => {
    await runAuth('remote');
    expect(mocks.connect.mock.calls[0][5]).toEqual({ interactiveAuth: true });
  });

  it('reports success when tokens are saved', async () => {
    mocks.oauthStarted = true;
    mocks.loadOAuthData.mockResolvedValue({
      tokens: { access_token: 'abc', token_type: 'Bearer' },
      scope: 'mcp:tools',
      updatedAt: '2026-01-01T00:00:00.000Z',
    });

    const result = await runAuth('remote');
    expect(result.success).toBe(true);
    expect(result.output).toContain('Authentication successful');
    expect(result.output).toContain('/fake/mcpu/oauth-secrets.json');
    expect(result.output).toContain('Scope: mcp:tools');
    expect(mocks.loadOAuthData).toHaveBeenCalledWith('remote', 'https://mcp.example.test/mcp', undefined);
  });

  it('fails when OAuth started but no tokens were saved', async () => {
    mocks.oauthStarted = true;
    const result = await runAuth('remote');
    expect(result.success).toBe(false);
    expect(result.exitCode).toBe(1);
    expect(result.error).toContain('no tokens were saved');
  });

  it('fails without a server unless --list is given', async () => {
    const result = await executeCommand('auth', {}, { config: configPath, cwd: testDir });
    expect(result.success).toBe(false);
    expect(result.error).toContain('Missing server name');
  });

  describe('--list', () => {
    beforeEach(() => {
      mocks.listOAuthMetadata.mockResolvedValue({
        'remote@https://mcp.example.test/mcp': {
          server: 'remote',
          serverUrl: 'https://mcp.example.test/mcp',
          loggedIn: true,
          scope: 'read',
          tokensExpireAt: '2026-01-01T00:01:00.000Z',
          updatedAt: '2026-01-01T00:00:00.000Z',
        },
      });
    });

    it('prints a table of HTTP servers', async () => {
      const result = await executeCommand('auth', { list: true }, { config: configPath, cwd: testDir });
      expect(result.success).toBe(true);
      const lines = result.output!.split('\n');
      expect(lines[0]).toMatch(/^SERVER\s+STATUS\s+EXPIRES\s+SCOPE\s+URL$/);
      expect(lines[1]).toContain('remote');
      expect(lines[1]).toContain('logged in');
      expect(lines[1]).toContain('2026-01-01T00:01:00.000Z');
      expect(result.output).not.toContain('local');
      expect(result.output).not.toContain('secret-token');
      expect(mocks.connect).not.toHaveBeenCalled();
    });

    it('prints JSON with --json', async () => {
      const result = await executeCommand('auth', { list: true }, { config: configPath, cwd: testDir, json: true });
      expect(JSON.parse(result.output!)).toEqual([{
        server: 'remote',
        url: 'https://mcp.example.test/mcp',
        loggedIn: true,
        scope: 'read',
        updatedAt: '2026-01-01T00:00:00.000Z',
        expiresAt: '2026-01-01T00:01:00.000Z',
      }]);
    });

    it('marks a login saved under a URL no longer in config as stale', async () => {
      mocks.listOAuthMetadata.mockResolvedValue({
        'remote@https://old.example.test/mcp': {
          server: 'remote', serverUrl: 'https://old.example.test/mcp', loggedIn: true,
          updatedAt: '2026-01-01T00:00:00.000Z',
        },
      });
      const result = await executeCommand('auth', { list: true }, { config: configPath, cwd: testDir });
      const lines = result.output!.split('\n');
      expect(lines).toHaveLength(3);
      expect(lines[1]).toMatch(/^remote\s+-\s/);
      expect(lines[2]).toMatch(/^remote\s+logged in \(stale: URL not in config\)\s.*https:\/\/old\.example\.test\/mcp$/);
    });

    it('keeps a long scope short in the table and whole in JSON', async () => {
      const scope = Array.from({ length: 44 }, (_, i) => `read:confluence-scope-${i}`).join(' ');
      mocks.listOAuthMetadata.mockResolvedValue({
        'remote@https://mcp.example.test/mcp': {
          server: 'remote', serverUrl: 'https://mcp.example.test/mcp', loggedIn: true, scope,
          updatedAt: '2026-01-01T00:00:00.000Z',
        },
      });
      const table = await executeCommand('auth', { list: true }, { config: configPath, cwd: testDir });
      const row = table.output!.split('\n')[1];
      expect(row.length).toBeLessThan(150);
      expect(row).toContain('read:confluence-scope-0');
      expect(row).toMatch(/\(\+\d+ more\)/);

      const json = await executeCommand('auth', { list: true }, { config: configPath, cwd: testDir, json: true });
      expect(JSON.parse(json.output!)[0].scope).toBe(scope);
    });
  });

  describe('--logout', () => {
    it('reports revocation and every removed URL', async () => {
      mocks.logout.mockResolvedValue({
        server: 'remote', removed: true, revoked: true,
        removedUrls: ['https://mcp.example.test/mcp', 'https://old.example.test/mcp'],
      });
      const result = await executeCommand('auth', { server: 'remote', logout: true }, { config: configPath, cwd: testDir });
      expect(result.success).toBe(true);
      expect(result.output).toBe([
        'Logged out of "remote" (token revoked). Removed credentials for:',
        '  https://mcp.example.test/mcp',
        '  https://old.example.test/mcp',
      ].join('\n'));
      expect(mocks.logout).toHaveBeenCalledWith('remote', undefined);
      expect(mocks.connect).not.toHaveBeenCalled();
    });

    it('logs out by name when the server is no longer configured', async () => {
      mocks.logout.mockResolvedValue({ server: 'gone', removed: true, revoked: false, removedUrls: ['https://gone.test/'] });
      const result = await executeCommand('auth', { server: 'gone', logout: true }, { config: configPath, cwd: testDir });
      expect(mocks.logout).toHaveBeenCalledWith('gone', undefined);
      expect(result.output).toBe([
        'Logged out of "gone". Removed credentials for:',
        '  https://gone.test/',
        "The server did not revoke this login, so it may still be valid. Remove mcpu from your account's connected apps to end it.",
      ].join('\n'));
    });

    it('logs out of the account in use, or the one named with --account', async () => {
      await writeFile(configPath, JSON.stringify({
        remote: { url: 'https://mcp.example.test/mcp', account: 'work', profiles: { codex: { account: 'ro' } } },
      }));
      mocks.logout.mockResolvedValue({
        server: 'remote', account: 'work', removed: true, revoked: false, removedUrls: ['https://mcp.example.test/mcp'], otherAccounts: ['ro'],
      });
      const run = (extra: object, options = {}) =>
        executeCommand('auth', { server: 'remote', logout: true, ...extra }, { config: configPath, cwd: testDir, ...options });
      const result = await run({});
      expect(mocks.logout).toHaveBeenLastCalledWith('remote', 'work');
      expect(result.output).toContain('Logged out of "remote" (account work)');
      expect(result.output).toContain('Still logged in to other accounts: ro. Log out with --account <name>.');
      await run({}, { profile: 'codex' });
      expect(mocks.logout).toHaveBeenLastCalledWith('remote', 'ro');
      await run({ account: 'old' });
      expect(mocks.logout).toHaveBeenLastCalledWith('remote', 'old');
      await run({ account: 'default' });
      expect(mocks.logout).toHaveBeenLastCalledWith('remote', undefined);
    });

    it('rejects --account without --logout', async () => {
      const result = await executeCommand('auth', { server: 'remote', account: 'ro' }, { config: configPath, cwd: testDir });
      expect(result.success).toBe(false);
      expect(result.error).toContain('--account only works with --logout');
      expect(mocks.connect).not.toHaveBeenCalled();
    });

    it('reports when nothing was saved', async () => {
      mocks.logout.mockResolvedValue({ server: 'remote', removed: false, revoked: false, removedUrls: [] });
      const result = await executeCommand('auth', { server: 'remote', logout: true }, { config: configPath, cwd: testDir });
      expect(result.success).toBe(true);
      expect(result.output).toContain('No saved OAuth credentials');
    });
  });
});
