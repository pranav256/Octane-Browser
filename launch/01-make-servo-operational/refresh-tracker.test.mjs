import assert from 'node:assert/strict';
import childProcess from 'node:child_process';
import fs from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

for (const [name, code, failures] of [
  ['retry a brief lock', 'EPERM', 1],
  ['stop after six attempts on a persistent lock', 'EPERM', 6],
  ['report other errors immediately', 'ENOSPC', 1],
]) {
  test(name, { skip: process.platform !== 'win32' }, async t => {
    const dir = fs.mkdtempSync(join(tmpdir(), 'octane-tracker-'));
    const script = join(dir, 'refresh-tracker.mjs');
    const file = join(dir, 'tracker-index.json');
    fs.copyFileSync(new URL('./refresh-tracker.mjs', import.meta.url), script);
    fs.writeFileSync(file, '{}');
    t.after(() => {
      t.mock.restoreAll();
      syncBuiltinESMExports();
      for (const path of [file, file + '.tmp', script]) fs.rmSync(path, { force: true });
      fs.rmdirSync(dir);
    });
    const page = { nodes: [], totalCount: 0, pageInfo: { hasNextPage: false, endCursor: null } };
    const repository = { issues: page, pullRequests: page };
    t.mock.method(childProcess, 'execFileSync', () => JSON.stringify({ data: { repository } }));
    const rename = fs.renameSync;
    let calls = 0;
    t.mock.method(fs, 'renameSync', (...args) => {
      if (++calls <= failures) throw Object.assign(new Error(code), { code, syscall: 'rename' });
      return rename(...args);
    });
    syncBuiltinESMExports();
    const refresh = import(pathToFileURL(script));
    if (failures > 1 || code !== 'EPERM') {
      await assert.rejects(refresh, { code });
      assert.equal(calls, failures);
      assert.equal(fs.readFileSync(file, 'utf8'), '{}');
    } else {
      await refresh;
      const entries = Object.values(JSON.parse(fs.readFileSync(file, 'utf8')));
      assert.equal(entries.length, 3);
      assert(entries.every(entry => entry.complete && !entry.error));
    }
  });
}
