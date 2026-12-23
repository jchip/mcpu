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
}));

vi.mock('../../src/client.ts', () => ({
  MCPClient: vi.fn().mockImplementation(() => ({
    connect: mocks.connect,
    disconnect: mocks.disconnect,
  })),
}));

vi.mock('../../src/oauth-store.ts', () => ({
  getMcpuDataPath: () => '/fake/mcpu/data.json',
  loadOAuthData: mocks.loadOAuthData,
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
    expect(result.output).toContain('/fake/mcpu/data.json');
    expect(result.output).toContain('Scope: mcp:tools');
    expect(mocks.loadOAuthData).toHaveBeenCalledWith('remote', 'https://mcp.example.test/mcp');
  });

  it('fails when OAuth started but no tokens were saved', async () => {
    mocks.oauthStarted = true;
    const result = await runAuth('remote');
    expect(result.success).toBe(false);
    expect(result.exitCode).toBe(1);
    expect(result.error).toContain('no tokens were saved');
  });
});
