import { describe, it, expect, beforeAll, afterAll } from 'vitest';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// `mcpu servers <pattern>` when the pattern matches nothing.
describe('mcpu servers <pattern>', () => {
  let root: string;
  const bin = join(__dirname, '..', 'bin', 'mcpu.mjs');

  function envFor(configHome: string): NodeJS.ProcessEnv {
    return {
      ...process.env,
      XDG_CONFIG_HOME: configHome,
      XDG_STATE_HOME: join(root, 'state'),
      XDG_CACHE_HOME: join(root, 'cache'),
      XDG_DATA_HOME: join(root, 'data'),
    };
  }

  function servers(configHome: string, ...args: string[]) {
    return spawnSync(process.execPath, [bin, 'servers', ...args], {
      cwd: root, env: envFor(configHome), encoding: 'utf-8', timeout: 60000,
    });
  }

  beforeAll(() => {
    root = mkdtempSync(join(tmpdir(), 'mcpu-servers-'));
    const configDir = join(root, 'config', 'mcpu');
    mkdirSync(configDir, { recursive: true });
    writeFileSync(join(configDir, 'config.json'), JSON.stringify({
      alpha: { command: 'true' },
      beta: { url: 'http://127.0.0.1:9/mcp' },
    }));
    mkdirSync(join(root, 'empty', 'mcpu'), { recursive: true });
  });

  afterAll(() => {
    rmSync(root, { recursive: true, force: true });
  });

  it('says nothing matched, not that no servers are configured', () => {
    const result = servers(join(root, 'config'), 'zzz');
    expect(result.status).toBe(0);
    expect(result.stdout).toContain('No servers match "zzz" (2 configured).');
    expect(result.stdout).not.toContain('No MCP servers configured');
  });

  it('still lists the servers a pattern matches', () => {
    const result = servers(join(root, 'config'), 'alp');
    expect(result.stdout).toContain('- alpha');
    expect(result.stdout).not.toContain('- beta');
  });

  it('keeps the setup help when no servers are configured', () => {
    const result = servers(join(root, 'empty'), 'zzz');
    expect(result.stdout).toContain('No MCP servers configured.');
  });
});
