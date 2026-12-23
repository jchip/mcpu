import { describe, it, expect } from 'vitest';
import { spawnSync } from 'node:child_process';
import { join } from 'node:path';

// The bins run src/*.ts through Node's type stripping, which rejects
// TS-only syntax such as parameter properties and enums.
describe('bins run from source with plain node', () => {
  const binDir = join(__dirname, '..', 'bin');

  for (const [bin, args] of [['mcpu.mjs', ['--version']], ['mcpu-daemon.mjs', ['--help']]] as const) {
    it(`${bin} starts`, () => {
      const result = spawnSync(process.execPath, [join(binDir, bin), ...args], { encoding: 'utf-8', timeout: 30000 });
      expect(result.stderr).not.toContain('ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX');
      expect(result.status).toBe(0);
    });
  }
});
