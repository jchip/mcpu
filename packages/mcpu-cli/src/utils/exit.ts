/**
 * Exit once stdout and stderr have flushed. When they are pipes, a bare
 * process.exit() drops whatever is still queued past the first 64 KB.
 * Never resolves: the process ends first.
 */
export function exitAfterFlush(code: number): Promise<never> {
  return new Promise(() => {
    let pending = 2;
    const done = () => {
      if (--pending === 0) process.exit(code);
    };
    process.stdout.write('', done);
    process.stderr.write('', done);
  });
}
