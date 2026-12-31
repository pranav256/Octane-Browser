import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';

const file = new URL('tracker-index.json', import.meta.url);
const pending = new URL('tracker-index.json.tmp', import.meta.url);
const index = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : {};
const kinds = ['issues', 'pullRequests'];
const previousRepository = 'pranav256/Octane-Browser';
const repository = 'pranav256/Volteia';
if (index[previousRepository]) {
  assert(!index[repository], 'Both repository identities exist. Preserve and reconcile their inventories first.');
  index[repository] = index[previousRepository];
  index[repository].previousRepositories = [previousRepository];
  delete index[previousRepository];
}

async function save() {
  writeFileSync(pending, JSON.stringify(index) + '\n');
  // A Windows reader can briefly prevent atomic replacement of the index.
  for (let wait = 20; ; wait *= 2) {
    try {
      return renameSync(pending, file);
    } catch (error) {
      if (process.platform !== 'win32' || error.code !== 'EPERM' || wait > 320) throw error;
      await delay(wait);
    }
  }
}

function page(repo, scans) {
  const [owner, name] = repo.split('/');
  const fields = kinds.filter(k => !scans[k].done).map(k => {
    const { cursor, since } = scans[k];
    const order = since ? 'field:UPDATED_AT,direction:DESC' : 'field:CREATED_AT,direction:ASC';
    return `${k}(first:100,after:${JSON.stringify(cursor)},orderBy:{${order}}){
      totalCount pageInfo{endCursor hasNextPage}
      nodes{number url title state updatedAt ${k === 'pullRequests' ? 'isDraft' : ''}}}`;
  });
  const query = `query{repository(owner:"${owner}",name:"${name}"){${fields.join(' ')}}}`;
  const result = JSON.parse(execFileSync('gh', ['api', 'graphql', '-f', `query=${query}`],
    { encoding: 'utf8', timeout: 45000, maxBuffer: 4 * 1024 * 1024 }));
  assert(!result.errors && result.data?.repository);
  return { query, records: result.data.repository };
}

for (const repo of ['pranav256/Volteia', 'pranav256/servo-agent-browser', 'servo/servo']) {
  const entry = index[repo] ??= { items: {} };
  if (!entry.scans || entry.complete) {
    entry.started = new Date().toISOString();
    entry.complete = false;
    entry.scans = Object.fromEntries(kinds.map(k => [k, {
      since: entry.watermark ?? null, cursor: null, pages: 0, received: 0, done: false,
    }]));
  }
  const { scans, items } = entry;
  for (const k of kinds) {
    const scan = scans[k];
    if (scan.done && scan.indexed !== undefined && (scan.indexed !== scan.total || scan.seen)) {
      // An incremental refresh cannot identify records that disappeared from the listing.
      scans[k] = { since: null, cursor: null, pages: 0, received: 0, done: false, seen: [] };
    }
  }
  try {
    while (kinds.some(k => !scans[k].done)) {
      const { query, records } = page(repo, scans);
      for (const k of kinds.filter(k => !scans[k].done)) {
        const scan = scans[k];
        const { totalCount, nodes, pageInfo } = records[k];
        assert(Number.isInteger(totalCount) && Array.isArray(nodes));
        assert(!pageInfo.hasNextPage || (pageInfo.endCursor && pageInfo.endCursor !== scan.cursor));
        for (const node of nodes) {
          const { number, ...data } = node;
          assert(Number.isSafeInteger(number) && number > 0 && Number.isFinite(Date.parse(data.updatedAt)));
          assert.equal(data.url, `https://github.com/${repo}/${k === 'issues' ? 'issues' : 'pull'}/${number}`);
          assert(['OPEN', 'CLOSED', 'MERGED'].includes(data.state));
          if (k === 'pullRequests') assert.equal(typeof data.isDraft, 'boolean');
          const old = items[number] ?? entry.unlisted?.[number];
          items[number] = { kind: k, ...data, disposition: old?.updatedAt === data.updatedAt ? old.disposition : 'unreviewed' };
          const previousUrls = new Set(old?.previousUrls ?? []);
          if (old?.url && old.url !== data.url) previousUrls.add(old.url);
          if (previousUrls.size) items[number].previousUrls = [...previousUrls];
          if (entry.unlisted) delete entry.unlisted[number];
          scan.seen?.push(number);
        }
        scan.pages++;
        scan.received += nodes.length;
        scan.total = totalCount;
        scan.cursor = pageInfo.endCursor;
        scan.done = !pageInfo.hasNextPage || Boolean(scan.since && nodes.some(n => Date.parse(n.updatedAt) < Date.parse(scan.since)));
        scan.query = query;
      }
      entry.updated = new Date().toISOString();
      delete entry.error;
      await save();
    }
    for (const k of kinds) {
      const scan = scans[k];
      if (scan.seen) {
        const seen = new Set(scan.seen);
        if (seen.size === scan.total && scan.received === scan.total) {
          for (const [number, item] of Object.entries(items)) {
            if (item.kind !== k || seen.has(Number(number))) continue;
            (entry.unlisted ??= {})[number] = item;
            delete items[number];
          }
          delete scan.seen;
        }
      }
      scan.indexed = Object.values(items).filter(item => item.kind === k).length;
    }
    entry.complete = kinds.every(k => !scans[k].seen && scans[k].indexed === scans[k].total);
    if (entry.complete) {
      entry.watermark = entry.started;
      delete entry.error;
    } else entry.error = 'Pagination exhausted but counts disagree; reconcile before using as complete.';
    await save();
    console.log(repo, entry.updated, kinds.map(k => `${k}: ${scans[k].indexed}/${scans[k].total}`).join(', '));
    if (!entry.complete) process.exitCode = 1;
  } catch (error) {
    if (error.syscall === 'rename') throw error;
    entry.complete = false;
    entry.error = `Interrupted at ${new Date().toISOString()}: ${error.code ?? error.name}; resume at saved cursors`;
    await save();
    throw error;
  }
}
