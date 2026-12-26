import { describe, it, expect } from 'vitest';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// A bare process.exit() cut piped stdout off at 64 KB.
describe('mcpu output through a pipe', () => {
  it('is not truncated past 64 KB', () => {
    const root = mkdtempSync(join(tmpdir(), 'mcpu-pipe-'));
    try {
      const configDir = join(root, 'config', 'mcpu');
      mkdirSync(configDir, { recursive: true });
      const server = join(__dirname, 'fixtures', 'big-tools-server.mjs');
      writeFileSync(join(configDir, 'config.json'), JSON.stringify({ big: { command: process.execPath, args: [server] } }));
      const env = {
        ...process.env,
        XDG_CONFIG_HOME: join(root, 'config'),
        XDG_STATE_HOME: join(root, 'state'),
        XDG_CACHE_HOME: join(root, 'cache'),
        XDG_DATA_HOME: join(root, 'data'),
      };
      const bin = join(__dirname, '..', 'bin', 'mcpu.mjs');
      const result = spawnSync(process.execPath, [bin, '--json', 'info', 'big'], { cwd: root, env, encoding: 'utf-8', timeout: 60000 });
      expect(result.status).toBe(0);
      expect(result.stdout.length).toBeGreaterThan(100_000);
      expect(JSON.parse(result.stdout)).toBeTruthy();
      expect(result.stdout).toContain('END');
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
