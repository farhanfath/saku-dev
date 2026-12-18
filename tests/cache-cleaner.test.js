import test from 'node:test';
import assert from 'node:assert/strict';
import {
  formatBytes,
  formatCount,
  computeDriveSegments,
  isItemVisible,
  groupItemsByCategory,
  selectableIdsForMode,
  summarizeSelection,
  pruneSelection,
} from '../src/cache-cleaner-state.js';

const sampleItems = [
  { id: 't1', name: 'User Temp', category: 'temp', bytes: 500 * 1024 * 1024, exists: true, cleanable: true, custom: false },
  { id: 't2', name: 'Empty Temp', category: 'temp', bytes: 0, exists: true, cleanable: true, custom: false },
  { id: 'd1', name: 'npm cache', category: 'dev', bytes: 2 * 1024 * 1024 * 1024, exists: true, cleanable: true, custom: false },
  { id: 'i1', name: 'Docker', category: 'info', bytes: 10 * 1024 * 1024 * 1024, exists: true, cleanable: false, custom: false },
  { id: 'c1', name: 'Custom Empty', category: 'temp', bytes: 0, exists: true, cleanable: true, custom: true },
  { id: 'c2', name: 'Custom Logs', category: 'temp', bytes: 10 * 1024 * 1024, exists: true, cleanable: true, custom: true },
];

test('formatBytes formats bytes cleanly with Indonesian comma decimal', () => {
  assert.equal(formatBytes(0), '0 B');
  assert.equal(formatBytes(512), '512 B');
  assert.equal(formatBytes(1536), '1,5 KB');
  assert.equal(formatBytes(150 * 1024 * 1024), '150 MB');
  assert.equal(formatBytes(2.5 * 1024 * 1024 * 1024), '2,50 GB');
});

test('formatCount formats file counts cleanly', () => {
  assert.equal(formatCount(0), '0 file');
  assert.equal(formatCount(42), '42 file');
});

test('computeDriveSegments separates data usage and reclaimable cache accurately', () => {
  const seg = computeDriveSegments({
    totalBytes: 100,
    usedBytes: 80,
    reclaimableBytes: 20,
  });
  assert.equal(seg.usedPercent, 80);
  assert.equal(seg.dataPercent, 60);
  assert.equal(seg.reclaimPercent, 20);
});

test('isItemVisible hides empty presets by default but always keeps custom folders', () => {
  assert.equal(isItemVisible(sampleItems[0], false), true);
  assert.equal(isItemVisible(sampleItems[1], false), false);
  assert.equal(isItemVisible(sampleItems[1], true), true);
  assert.equal(isItemVisible(sampleItems[4], false), true);
});

test('groupItemsByCategory sorts descending by size and respects showEmpty', () => {
  const compact = groupItemsByCategory(sampleItems, false);
  assert.deepEqual(compact.temp.map(i => i.id), ['t1', 'c2', 'c1']);
  assert.deepEqual(compact.dev.map(i => i.id), ['d1']);
  assert.deepEqual(compact.info.map(i => i.id), ['i1']);

  const all = groupItemsByCategory(sampleItems, true);
  assert.equal(all.temp.length, 4);
});

test('selectableIdsForMode never selects info-only or empty items', () => {
  const tempOnly = selectableIdsForMode(sampleItems, 'temp');
  assert.deepEqual([...tempOnly].sort(), ['c2', 't1']);

  const all = selectableIdsForMode(sampleItems, 'all');
  assert.deepEqual([...all].sort(), ['c2', 'd1', 't1']);
});

test('summarizeSelection ignores non-cleanable IDs and detects custom cleanable items', () => {
  const summary = summarizeSelection(sampleItems, new Set(['t1', 'i1', 'c2']));
  assert.equal(summary.count, 2);
  assert.equal(summary.bytes, 510 * 1024 * 1024);
  assert.equal(summary.hasCustomCleanable, true);
  assert.deepEqual(summary.names, ['User Temp', 'Custom Logs']);
});

test('pruneSelection removes stale or now-empty item IDs after rescan', () => {
  const pruned = pruneSelection(sampleItems, new Set(['t1', 't2', 'i1', 'missing']));
  assert.deepEqual([...pruned], ['t1']);
});
