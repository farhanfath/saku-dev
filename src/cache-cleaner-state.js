export function formatBytes(bytes) {
  const value = Number(bytes) || 0;
  if (value <= 0) return '0 B';
  if (value < 1024) return `${value} B`;
  const kb = value / 1024;
  if (kb < 1024) return `${kb.toFixed(kb >= 100 ? 0 : 1).replace('.', ',')} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(mb >= 100 ? 0 : 1).replace('.', ',')} MB`;
  const gb = mb / 1024;
  if (gb < 1024) return `${gb.toFixed(2).replace('.', ',')} GB`;
  const tb = gb / 1024;
  return `${tb.toFixed(2).replace('.', ',')} TB`;
}

export function formatCount(count) {
  const n = Math.max(0, Math.floor(Number(count) || 0));
  return `${n.toLocaleString('id-ID')} file`;
}

export function computeDriveSegments(drive) {
  const total = Math.max(1, Number(drive?.totalBytes) || 0);
  const used = Math.min(total, Math.max(0, Number(drive?.usedBytes) || 0));
  const reclaimable = Math.min(used, Math.max(0, Number(drive?.reclaimableBytes) || 0));
  const dataUsed = Math.max(0, used - reclaimable);

  const usedPercent = Math.round((used / total) * 100);
  const dataPercent = (dataUsed / total) * 100;
  const reclaimPercent = (reclaimable / total) * 100;

  return {
    usedPercent,
    dataPercent: Math.min(100, Math.max(0, dataPercent)),
    reclaimPercent: Math.min(100 - Math.min(100, dataPercent), Math.max(0, reclaimPercent)),
  };
}

export function isItemVisible(item, showEmpty) {
  if (!item) return false;
  if (item.custom) return true;
  if (showEmpty) return true;
  return Boolean(item.exists && item.bytes > 0);
}

export function groupItemsByCategory(items, showEmpty = false) {
  const groups = { temp: [], dev: [], info: [] };
  for (const item of items || []) {
    if (!isItemVisible(item, showEmpty)) continue;
    const key = item.category === 'temp' ? 'temp' : item.category === 'dev' ? 'dev' : 'info';
    groups[key].push(item);
  }
  const bySizeDesc = (a, b) => (b.bytes - a.bytes) || a.name.localeCompare(b.name, 'id');
  groups.temp.sort(bySizeDesc);
  groups.dev.sort(bySizeDesc);
  groups.info.sort(bySizeDesc);
  return groups;
}

export function selectableIdsForMode(items, mode) {
  const ids = new Set();
  for (const item of items || []) {
    if (!item.cleanable || !item.exists || item.bytes <= 0) continue;
    if (mode === 'all') {
      ids.add(item.id);
    } else if (mode === 'temp' && item.category === 'temp') {
      ids.add(item.id);
    }
  }
  return ids;
}

export function summarizeSelection(items, selectedIds) {
  let count = 0;
  let bytes = 0;
  let hasCustomCleanable = false;
  const names = [];
  for (const item of items || []) {
    if (!item.cleanable || !selectedIds.has(item.id)) continue;
    count += 1;
    bytes += Number(item.bytes) || 0;
    if (item.custom) hasCustomCleanable = true;
    names.push(item.name);
  }
  return { count, bytes, hasCustomCleanable, names };
}

export function pruneSelection(items, selectedIds) {
  const valid = new Set(
    (items || [])
      .filter(item => item.cleanable && item.exists && item.bytes > 0)
      .map(item => item.id),
  );
  const next = new Set();
  for (const id of selectedIds) {
    if (valid.has(id)) next.add(id);
  }
  return next;
}
