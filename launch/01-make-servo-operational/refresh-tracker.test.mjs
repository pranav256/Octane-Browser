import assert from 'node:assert/strict';
import childProcess from 'node:child_process';
import fs from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

function fixture(t, index = {}) {
  const dir = fs.mkdtempSync(join(tmpdir(), 'volteia-tracker-'));
  const script = join(dir, 'refresh-tracker.mjs');
  const file = join(dir, 'tracker-index.json');
  fs.copyFileSync(new URL('./refresh-tracker.mjs', import.meta.url), script);
  fs.writeFileSync(file, JSON.stringify(index));
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    for (const path of [file, file + '.tmp', script]) fs.rmSync(path, { force: true });
    fs.rmdirSync(dir);
  });
  return { script, file };
}

test('reconcile only the mismatched inventory and keep unlisted records', async t => {
  const repo = 'servo/servo';
  const updatedAt = '2026-12-29T00:00:00Z';
  const issue = number => ({ number, url: `https://github.com/${repo}/issues/${number}`, title: 'Test', state: 'OPEN', updatedAt });
  const old = { ...issue(2), kind: 'issues', disposition: 'reviewed' };
  const { script, file } = fixture(t, { [repo]: {
    started: updatedAt, complete: false,
    items: { 1: { ...issue(1), kind: 'issues' }, 2: old, 4: { kind: 'issues' }, 5: { kind: 'pullRequests' } },
    scans: { issues: { done: true, indexed: 3, total: 2 }, pullRequests: { done: true, indexed: 1, total: 1 } },
  } });
  const empty = { nodes: [], totalCount: 0, pageInfo: { hasNextPage: false, endCursor: null } };
  let requests = 0;
  t.mock.method(childProcess, 'execFileSync', (_, args) => {
    const query = args.at(-1);
    const repository = { issues: empty, pullRequests: empty };
    if (query.includes('owner:"servo"')) {
      assert(!query.includes('pullRequests('));
      assert(query.includes('field:CREATED_AT'));
      assert(query.includes(++requests === 1 ? 'after:null' : 'after:"next"'));
      repository.issues = { totalCount: 2, nodes: [issue(requests + 1)],
        pageInfo: { hasNextPage: requests === 1, endCursor: 'next' } };
    }
    return JSON.stringify({ data: { repository } });
  });
  syncBuiltinESMExports();
  const original = process.exitCode;
  try {
    await import(pathToFileURL(script));
    const result = JSON.parse(fs.readFileSync(file, 'utf8'))[repo];
    assert.equal(requests, 2);
    assert.equal(result.complete, true);
    assert.deepEqual(Object.keys(result.items), ['2', '3', '5']);
    assert.equal(result.items[2].disposition, 'reviewed');
    assert.deepEqual(Object.keys(result.unlisted), ['1', '4']);
  } finally {
    process.exitCode = original;
  }
});

test('rename preserves repository inventory, review state and previous URLs', async t => {
  const previous = 'pranav256/Octane-Browser';
  const repository = 'pranav256/Volteia';
  const updatedAt = '2026-12-29T00:00:00Z';
  const old = { kind: 'pullRequests', url: 'https://github.com/' + previous + '/pull/1',
    title: 'Retained work', state: 'CLOSED', isDraft: false, updatedAt, disposition: 'reviewed' };
  const { script, file } = fixture(t, { [previous]: { items: { 1: old }, watermark: updatedAt, complete: true } });
  const empty = { nodes: [], totalCount: 0, pageInfo: { hasNextPage: false, endCursor: null } };
  t.mock.method(childProcess, 'execFileSync', (_, args) => {
    const result = { issues: empty, pullRequests: empty };
    if (args.at(-1).includes('name:"Volteia"')) {
      result.pullRequests = { ...empty, totalCount: 1,
        nodes: [{ ...old, number: 1, url: 'https://github.com/' + repository + '/pull/1' }] };
    }
    return JSON.stringify({ data: { repository: result } });
  });
  syncBuiltinESMExports();
  await import(pathToFileURL(script));
  const result = JSON.parse(fs.readFileSync(file, 'utf8'));
  assert.equal(result[previous], undefined);
  assert.deepEqual(result[repository].previousRepositories, [previous]);
  assert.equal(result[repository].items[1].disposition, 'reviewed');
  assert.deepEqual(result[repository].items[1].previousUrls, [old.url]);
});

for (const [name, code, failures] of [
  ['retry a brief lock', 'EPERM', 1],
  ['stop after six attempts on a persistent lock', 'EPERM', 6],
  ['report other errors immediately', 'ENOSPC', 1],
]) {
  test(name, { skip: process.platform !== 'win32' }, async t => {
    const { script, file } = fixture(t);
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
