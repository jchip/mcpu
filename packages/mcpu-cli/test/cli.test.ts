import { beforeEach, describe, expect, it, vi } from 'vitest';

describe('Direct CLI', () => {
  beforeEach(() => {
    vi.resetModules();
  });

  it('registers exec command on the mcpu CLI', async () => {
    let initConfig: any;

    class MockNixClap {
      version() {
        return this;
      }

      usage() {
        return this;
      }

      init2(config: any) {
        initConfig = config;
        return this;
      }

      on() {
        return this;
      }

      showHelp() {}

      async parseAsync() {
        return {};
      }
    }

    vi.doMock('nix-clap', () => ({
      NixClap: MockNixClap,
    }));

    await import('../src/cli.ts');

    expect(initConfig.subCommands.exec).toBeDefined();
    expect(initConfig.subCommands.exec.options).toMatchObject({
      file: expect.objectContaining({
        args: '<file string>',
      }),
      code: expect.objectContaining({
        args: '<code string>',
      }),
      timeout: expect.objectContaining({
        args: '<timeout number>',
      }),
    });
  });
});
