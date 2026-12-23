import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// Keep activity log writes out of the real ~/.local/state.
process.env.XDG_STATE_HOME = mkdtempSync(join(tmpdir(), 'mcpu-test-state-'));
