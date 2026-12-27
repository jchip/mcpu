import { describe, it, expect, beforeAll, afterAll } from 'vitest';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, readFileSync, realpathSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// End-to-end `mcpu call` against a server that echoes its arguments.
describe('mcpu call', () => {
  let root: string;
  let env: NodeJS.ProcessEnv;
  const bin = join(__dirname, '..', 'bin', 'mcpu.mjs');

  beforeAll(() => {
    root = mkdtempSync(join(tmpdir(), 'mcpu-call-'));
    const configDir = join(root, 'config', 'mcpu');
    mkdirSync(configDir, { recursive: true });
    const server = join(__dirname, 'fixtures', 'echo-args-server.mjs');
    const images = join(__dirname, 'fixtures', 'image-server.mjs');
    writeFileSync(join(configDir, 'config.json'), JSON.stringify({
      echo: { command: process.execPath, args: [server] },
      img: { command: process.execPath, args: [images] },
    }));
    env = {
      ...process.env,
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_STATE_HOME: join(root, 'state'),
      XDG_CACHE_HOME: join(root, 'cache'),
      XDG_DATA_HOME: join(root, 'data'),
    };
  });

  afterAll(() => {
    rmSync(root, { recursive: true, force: true });
  });

  function run(args: string[], input?: string) {
    return spawnSync(process.execPath, [bin, 'call', ...args], { cwd: root, env, input, encoding: 'utf-8', timeout: 60000 });
  }

  function echo(...args: string[]) {
    const result = run(['echo', 'echo', ...args]);
    expect(result.stderr).toBe('');
    expect(result.status).toBe(0);
    return JSON.parse(result.stdout);
  }

  describe('arguments', () => {
    it('keeps a string value exactly as typed', () => {
      expect(echo('--text=007')).toEqual({ text: '007' });
    });

    it('takes the next token as the value of --key value', () => {
      expect(echo('--text', 'hello', '--n', '5')).toEqual({ text: 'hello', n: 5 });
    });

    it('sends an empty string for --key=', () => {
      expect(echo('--text=')).toEqual({ text: '' });
    });

    it('sends true for a bare flag', () => {
      expect(echo('--flag', '--text=x')).toEqual({ flag: true, text: 'x' });
      expect(echo('--text=x', '--flag')).toEqual({ flag: true, text: 'x' });
    });

    it('sends a dashed key once, as typed', () => {
      expect(echo('--my-key=1')).toEqual({ 'my-key': '1' });
    });

    it('keeps --no- and dashed keys literal with a :type suffix', () => {
      expect(echo('--no-op:object="x"', '--x-y:object={"a":1}')).toEqual({ 'no-op': 'x', 'x-y': { a: 1 } });
    });

    it('maps a dashed key to the camelCase name the schema has', () => {
      expect(echo('--camel-name=x')).toEqual({ camelName: 'x' });
    });

    it('converts by schema type and :type suffix', () => {
      expect(echo('--tags=["a,b"]', '--n=5', '--obj={"a":1}', '--flag=false')).toEqual({ tags: ['a,b'], n: 5, obj: { a: 1 }, flag: false });
      expect(echo('--extra:number=5', '--other:object=[1]')).toEqual({ extra: 5, other: [1] });
    });

    it('does not pass mcpu call options to the tool', () => {
      expect(echo('--restart', '--text=a')).toEqual({ text: 'a' });
    });
  });

  describe('tool errors', () => {
    it('prints the error message without a stack trace', () => {
      const result = run(['echo', 'fail']);
      expect(result.status).toBe(1);
      expect(result.stderr.trim()).toBe('Error: something went wrong');
      expect(result.stdout).toBe('');
    });
  });

  describe('images', () => {
    it('saves an image to a file and prints its path', () => {
      const result = run(['img', 'image']);
      expect(result.stderr).toBe('');
      expect(result.status).toBe(0);
      const match = result.stdout.match(/^\[Image: image\/png saved to (.+\.png)\]$/m);
      expect(match).not.toBeNull();
      expect(match![1].startsWith(join(realpathSync(root), '.temp', 'mcpu-responses', 'img-image-'))).toBe(true);
      const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
      expect(readFileSync(match![1]).equals(Buffer.from(png, 'base64'))).toBe(true);
      expect(result.stdout).toContain('a pixel');
    });
  });

  describe('--stdin', () => {
    it('reads YAML arguments', () => {
      const result = run(['echo', 'echo', '--stdin'], 'text: "007"\nn: 5\ntags:\n  - a\n');
      expect(result.stderr).toBe('');
      expect(JSON.parse(result.stdout)).toEqual({ text: '007', n: 5, tags: ['a'] });
    });

    it('reads JSON arguments', () => {
      const result = run(['echo', 'echo', '--stdin'], '{"text": "hi", "obj": {"a": 1}}');
      expect(result.stderr).toBe('');
      expect(JSON.parse(result.stdout)).toEqual({ text: 'hi', obj: { a: 1 } });
    });

    it('lets flags override stdin keys', () => {
      const result = run(['echo', 'echo', '--stdin', '--text=flag'], 'text: stdin\nn: 1\n');
      expect(result.stderr).toBe('');
      expect(JSON.parse(result.stdout)).toEqual({ text: 'flag', n: 1 });
    });

    it('fails cleanly on input that is not a mapping', () => {
      const result = run(['echo', 'echo', '--stdin'], '- a\n- b\n');
      expect(result.status).toBe(1);
      expect(result.stderr).toMatch(/^Error: /);
      expect(result.stderr).not.toContain('file://');
    });
  });
});
