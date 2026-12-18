import { invoke, isTauri } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import './cache-cleaner.css';
import { confirmAction } from './dialog.js';
import {
  formatBytes,
  formatCount,
  computeDriveSegments,
  groupItemsByCategory,
  selectableIdsForMode,
  summarizeSelection,
  pruneSelection,
} from './cache-cleaner-state.js';

const $ = id => document.getElementById(id);

function icon(name) {
  const el = document.createElement('i');
  el.className = `ph ph-${name}`;
  el.setAttribute('aria-hidden', 'true');
  return el;
}

export function createCacheCleaner() {
  const native = isTauri();
  let report = null;
  let selectedIds = new Set();
  let showEmpty = false;
  let busy = false;
  let busyLabel = '';
  let updatesLocked = false;
  let scannedOnce = false;

  function notify(text, kind = 'info') {
    const el = $('cache-message');
    if (!el) return;
    el.className = `notice ${kind}`;
    el.replaceChildren(
      icon(kind === 'error' ? 'warning-circle' : kind === 'success' ? 'check-circle' : 'info'),
      document.createTextNode(text),
    );
    el.hidden = !text;
    el.setAttribute('role', kind === 'error' ? 'alert' : 'status');
  }

  function renderDrives() {
    const container = $('cache-drives');
    if (!container) return;
    if (!report || !report.drives || !report.drives.length) {
      container.replaceChildren();
      container.hidden = true;
      return;
    }
    container.hidden = false;
    const frag = document.createDocumentFragment();
    for (const drive of report.drives) {
      const seg = computeDriveSegments(drive);
      const card = document.createElement('article');
      card.className = 'drive-card';

      const top = document.createElement('div');
      top.className = 'drive-card-top';
      const title = document.createElement('span');
      title.className = 'drive-card-title';
      title.append(icon('hard-drive'), document.createTextNode(`Drive ${drive.drive}`));
      const free = document.createElement('span');
      free.className = 'drive-card-free';
      free.textContent = `${formatBytes(drive.freeBytes)} kosong`;
      top.append(title, free);

      const bar = document.createElement('div');
      bar.className = 'drive-bar';
      bar.setAttribute(
        'aria-label',
        `Drive ${drive.drive} terpakai ${seg.usedPercent} persen, cache bisa dibersihkan ${formatBytes(drive.reclaimableBytes)}`,
      );
      const barData = document.createElement('div');
      barData.className = 'drive-bar-data';
      barData.style.width = `${seg.dataPercent.toFixed(2)}%`;
      const barReclaim = document.createElement('div');
      barReclaim.className = 'drive-bar-reclaim';
      barReclaim.style.width = `${seg.reclaimPercent.toFixed(2)}%`;
      bar.append(barData, barReclaim);

      const meta = document.createElement('div');
      meta.className = 'drive-card-meta';
      const usage = document.createElement('span');
      usage.textContent = `Terpakai ${formatBytes(drive.usedBytes)} / ${formatBytes(drive.totalBytes)} (${seg.usedPercent}%)`;
      const pill = document.createElement('span');
      pill.className = `drive-reclaim-pill${drive.reclaimableBytes > 0 ? '' : ' zero'}`;
      pill.textContent =
        drive.reclaimableBytes > 0
          ? `Cache: ${formatBytes(drive.reclaimableBytes)}`
          : 'Cache bersih';
      meta.append(usage, pill);

      card.append(top, bar, meta);
      frag.append(card);
    }
    container.replaceChildren(frag);
  }

  async function copyCommand(command, button) {
    try {
      await navigator.clipboard.writeText(command);
      const original = button.textContent;
      button.textContent = 'Disalin';
      setTimeout(() => {
        if (button.isConnected) button.textContent = original;
      }, 1600);
    } catch {
      notify(`Salin manual perintah berikut: ${command}`, 'info');
    }
  }

  async function openFolder(id) {
    if (!native || updatesLocked) return;
    try {
      await invoke('open_cache_folder', { id });
    } catch (error) {
      notify(String(error), 'error');
    }
  }

  async function removeCustomFolder(item) {
    if (!native || busy || updatesLocked) return;
    const confirmed = await confirmAction(
      'Hapus dari daftar pantauan?',
      `Folder "${item.name}" hanya dihapus dari daftar Saku. File asli di perangkat tidak akan dihapus.`,
      'Hapus dari daftar',
    );
    if (!confirmed) return;
    busy = true;
    busyLabel = 'Memperbarui daftar folder…';
    updateUI();
    try {
      report = await invoke('remove_custom_cache_folder', { id: item.id });
      selectedIds = pruneSelection(report.items, selectedIds);
      notify(`"${item.name}" dihapus dari daftar pantauan.`, 'success');
    } catch (error) {
      notify(String(error), 'error');
    } finally {
      busy = false;
      busyLabel = '';
      renderAll();
    }
  }

  function buildItemRow(item) {
    const li = document.createElement('li');
    const isChecked = item.cleanable && selectedIds.has(item.id);
    li.className = `cache-row${isChecked ? ' selected' : ''}`;
    li.dataset.itemId = item.id;

    const checkWrap = document.createElement('div');
    checkWrap.className = 'cache-row-check';
    if (item.cleanable) {
      const cb = document.createElement('input');
      cb.type = 'checkbox';
      cb.checked = isChecked;
      cb.disabled = busy || updatesLocked || !item.exists || item.bytes <= 0;
      cb.setAttribute('aria-label', `Pilih ${item.name} (${formatBytes(item.bytes)})`);
      cb.addEventListener('change', () => {
        if (cb.checked) selectedIds.add(item.id);
        else selectedIds.delete(item.id);
        li.classList.toggle('selected', cb.checked);
        updateSummary();
      });
      checkWrap.append(cb);
    } else {
      const infoIc = icon('info');
      infoIc.classList.add('cache-row-info-icon');
      checkWrap.append(infoIc);
    }

    const main = document.createElement('div');
    main.className = 'cache-row-main';
    const head = document.createElement('div');
    head.className = 'cache-row-head';
    const nameEl = document.createElement('span');
    nameEl.className = 'cache-row-name';
    nameEl.textContent = item.name;
    head.append(nameEl);

    if (item.custom) {
      const tag = document.createElement('span');
      tag.className = 'cache-tag custom';
      tag.textContent = 'Custom';
      head.append(tag);
    }
    if (!item.exists) {
      const tag = document.createElement('span');
      tag.className = 'cache-tag';
      tag.textContent = 'Tidak ditemukan';
      head.append(tag);
    } else if (item.accessDenied) {
      const tag = document.createElement('span');
      tag.className = 'cache-tag warn';
      tag.textContent = 'Sebagian butuh Admin';
      head.append(tag);
    }

    const desc = document.createElement('p');
    desc.className = 'cache-row-desc';
    desc.textContent = item.description;

    const pathEl = document.createElement('span');
    pathEl.className = 'cache-row-path';
    pathEl.textContent = item.path;
    pathEl.title = item.path;

    main.append(head, desc, pathEl);

    const metrics = document.createElement('div');
    metrics.className = 'cache-row-metrics';
    const sizeEl = document.createElement('span');
    sizeEl.className = `cache-row-size${item.bytes >= 100 * 1024 * 1024 ? ' large' : ''}`;
    sizeEl.textContent = formatBytes(item.bytes);
    const filesEl = document.createElement('span');
    filesEl.className = 'cache-row-files';
    filesEl.textContent = item.exists ? formatCount(item.fileCount) : '—';
    metrics.append(sizeEl, filesEl);

    const actions = document.createElement('div');
    actions.className = 'cache-row-actions';

    if (item.hintCommand) {
      const copyBtn = document.createElement('button');
      copyBtn.type = 'button';
      copyBtn.className = 'button secondary cache-copy-btn';
      copyBtn.disabled = busy || updatesLocked;
      copyBtn.title = `Salin perintah: ${item.hintCommand}`;
      copyBtn.textContent = `Salin: ${item.hintCommand}`;
      copyBtn.addEventListener('click', () => copyCommand(item.hintCommand, copyBtn));
      actions.append(copyBtn);
    }

    if (item.exists) {
      const openBtn = document.createElement('button');
      openBtn.type = 'button';
      openBtn.className = 'icon-button open-btn';
      openBtn.disabled = busy || updatesLocked || !native;
      openBtn.title = 'Buka folder di Windows Explorer';
      openBtn.setAttribute('aria-label', `Buka ${item.name} di Explorer`);
      openBtn.append(icon('folder-open'));
      openBtn.addEventListener('click', () => openFolder(item.id));
      actions.append(openBtn);
    }

    if (item.custom) {
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'icon-button';
      delBtn.disabled = busy || updatesLocked || !native;
      delBtn.title = 'Hapus dari daftar pantauan (tidak menghapus file asli)';
      delBtn.setAttribute('aria-label', `Hapus ${item.name} dari daftar pantauan`);
      delBtn.append(icon('trash'));
      delBtn.addEventListener('click', () => removeCustomFolder(item));
      actions.append(delBtn);
    }

    li.append(checkWrap, main, metrics, actions);
    return li;
  }

  function renderList() {
    const area = $('cache-list-area');
    if (!area) return;

    if (busy && !report) {
      const loading = document.createElement('div');
      loading.className = 'cache-loading';
      loading.append(
        icon('spinner-gap'),
        document.createTextNode(busyLabel || 'Memindai folder temp, log, dan cache developer…'),
      );
      area.replaceChildren(loading);
      return;
    }

    if (!report) {
      const empty = document.createElement('div');
      empty.className = 'empty-state';
      const ic = document.createElement('div');
      ic.className = 'empty-icon';
      ic.append(icon('broom'));
      const h3 = document.createElement('h3');
      h3.textContent = native
        ? 'Belum dipindai'
        : 'Pratinjau tampilan Pembersih Cache';
      const p = document.createElement('p');
      p.textContent = native
        ? 'Klik Pindai ulang untuk memeriksa ukuran folder temp, log, dan cache developer.'
        : 'Jalankan aplikasi desktop Saku untuk memindai dan membersihkan cache lokal.';
      empty.append(ic, h3, p);
      area.replaceChildren(empty);
      return;
    }

    const groups = groupItemsByCategory(report.items, showEmpty);
    const sections = [
      {
        key: 'temp',
        title: 'Temp & Log',
        subtitle: 'Aman dihapus · isi folder dibersihkan',
        total: report.tempBytes,
        items: groups.temp,
        emptyText: 'Semua folder Temp & Log sudah bersih.',
      },
      {
        key: 'dev',
        title: 'Cache Developer',
        subtitle: 'Aman dihapus · diunduh ulang otomatis saat butuh',
        total: report.devBytes,
        items: groups.dev,
        emptyText: 'Tidak ada cache developer yang besar saat ini.',
      },
      {
        key: 'info',
        title: 'Info Saja',
        subtitle: 'Tidak pernah dihapus otomatis · gunakan perintah atau Explorer',
        total: report.infoBytes,
        items: groups.info,
        emptyText: 'Tidak ada folder Info Saja yang terdeteksi.',
      },
    ];

    const frag = document.createDocumentFragment();
    for (const sec of sections) {
      const box = document.createElement('div');
      box.className = 'cache-group';
      box.dataset.group = sec.key;

      const header = document.createElement('div');
      header.className = 'cache-group-header';
      const titleWrap = document.createElement('div');
      titleWrap.className = 'cache-group-title';
      titleWrap.append(document.createTextNode(sec.title));
      const sub = document.createElement('small');
      sub.textContent = `· ${sec.subtitle}`;
      titleWrap.append(sub);
      const totalEl = document.createElement('span');
      totalEl.className = 'cache-group-total';
      totalEl.textContent = formatBytes(sec.total);
      header.append(titleWrap, totalEl);
      box.append(header);

      if (!sec.items.length) {
        const empty = document.createElement('div');
        empty.className = 'cache-group-empty';
        empty.textContent = sec.emptyText;
        box.append(empty);
      } else {
        const ul = document.createElement('ul');
        ul.className = 'cache-rows';
        for (const item of sec.items) {
          ul.append(buildItemRow(item));
        }
        box.append(ul);
      }
      frag.append(box);
    }

    area.replaceChildren(frag);
  }

  function updateSummary() {
    const items = report?.items || [];
    const visibleCount = items.filter(i => (showEmpty ? true : i.custom || (i.exists && i.bytes > 0))).length;
    const sel = summarizeSelection(items, selectedIds);
    const hasTempCleanable = selectableIdsForMode(items, 'temp').size > 0;
    const hasAnyCleanable = selectableIdsForMode(items, 'all').size > 0;

    $('cache-item-count').textContent = String(visibleCount);
    const badge = $('cache-reclaim-badge');
    badge.textContent = report ? `Bisa dibersihkan: ${formatBytes(report.reclaimableBytes)}` : 'Belum dipindai';

    $('cache-rescan').disabled = !native || busy || updatesLocked;
    $('cache-add-custom').disabled = !native || busy || updatesLocked;
    $('cache-select-temp').disabled = busy || updatesLocked || !hasTempCleanable;
    $('cache-select-all').disabled = busy || updatesLocked || !hasAnyCleanable;
    $('cache-select-none').disabled = busy || updatesLocked || sel.count === 0;
    $('cache-show-empty').disabled = busy || updatesLocked;
    $('cache-clean').disabled = !native || busy || updatesLocked || sel.count === 0;

    const hint = $('cache-selection-hint');
    hint.textContent = sel.count
      ? `${sel.count} folder dipilih · ${formatBytes(sel.bytes)} siap dibersihkan`
      : 'Belum ada folder dipilih.';

    const title = $('cache-summary-title');
    const desc = $('cache-summary-description');
    if (busy) {
      title.textContent = busyLabel || 'Sedang memproses…';
      desc.textContent = 'Tunggu sampai pemindaian atau pembersihan selesai.';
    } else if (sel.count > 0) {
      title.textContent = `${sel.count} folder dipilih (${formatBytes(sel.bytes)})`;
      desc.textContent = 'Penghapusan bersifat permanen dan melewati file yang sedang dipakai.';
    } else if (report && report.reclaimableBytes > 0) {
      title.textContent = `${formatBytes(report.reclaimableBytes)} cache bisa dibersihkan`;
      desc.textContent = 'Centang folder yang diinginkan atau pakai tombol Pilih Temp & Log.';
    } else if (report) {
      title.textContent = 'Cache terpantau bersih';
      desc.textContent = 'Tidak ada sampah temp atau cache developer yang perlu dibersihkan.';
    } else {
      title.textContent = 'Siap memindai';
      desc.textContent = 'Tidak ada file yang dihapus sebelum lu memilih dan mengonfirmasi.';
    }
  }

  function updateUI() {
    updateSummary();
  }

  function renderAll() {
    renderDrives();
    renderList();
    updateSummary();
  }

  async function scan(silent = false) {
    if (!native || busy || updatesLocked) return;
    busy = true;
    busyLabel = 'Memindai folder cache…';
    scannedOnce = true;
    if (!silent) notify('');
    renderAll();
    try {
      report = await invoke('scan_cache_items');
      selectedIds = pruneSelection(report.items, selectedIds);
    } catch (error) {
      notify(String(error), 'error');
    } finally {
      busy = false;
      busyLabel = '';
      renderAll();
    }
  }

  async function cleanSelected() {
    if (!native || busy || updatesLocked || !report) return;
    const sel = summarizeSelection(report.items, selectedIds);
    if (!sel.count) return;

    const extraCustomNote = sel.hasCustomCleanable
      ? ' Untuk folder Custom, hanya isinya yang dihapus (folder induk tetap ada).'
      : '';
    const confirmed = await confirmAction(
      `Bersihkan ${sel.count} folder (${formatBytes(sel.bytes)})?`,
      `Isi folder yang dipilih akan dihapus permanen untuk membebaskan ruang disk. File yang sedang dipakai aplikasi akan dilewati.${extraCustomNote}`,
      'Bersihkan sekarang',
    );
    if (!confirmed) return;

    const ids = [...selectedIds];
    busy = true;
    busyLabel = `Membersihkan ${sel.count} folder cache…`;
    notify('');
    renderAll();
    try {
      const result = await invoke('clean_cache_items', { ids });
      report = result.report;
      selectedIds = new Set();

      const skippedTotal = (result.totalSkippedLocked || 0) + (result.totalSkippedDenied || 0);
      const freedLabel = formatBytes(result.totalFreedBytes);
      if (skippedTotal > 0) {
        notify(
          `Selesai! ${freedLabel} berhasil dibebaskan (${skippedTotal} item terkunci/terbatas dilewati dengan aman).`,
          'success',
        );
      } else {
        notify(`Selesai! ${freedLabel} berhasil dibebaskan.`, 'success');
      }
    } catch (error) {
      notify(String(error), 'error');
    } finally {
      busy = false;
      busyLabel = '';
      renderAll();
    }
  }

  function openCustomDialog() {
    if (!native || busy || updatesLocked) return;
    const dialog = $('cache-custom-dialog');
    $('cache-custom-path').value = '';
    $('cache-custom-name').value = '';
    $('cache-custom-mode-info').checked = true;
    const err = $('cache-custom-error');
    err.textContent = '';
    err.hidden = true;
    dialog.showModal();
  }

  function bindEvents() {
    $('cache-rescan')?.addEventListener('click', () => scan(false));
    $('cache-clean')?.addEventListener('click', cleanSelected);
    $('cache-add-custom')?.addEventListener('click', openCustomDialog);

    $('cache-select-temp')?.addEventListener('click', () => {
      if (!report || busy || updatesLocked) return;
      selectedIds = selectableIdsForMode(report.items, 'temp');
      renderList();
      updateSummary();
    });

    $('cache-select-all')?.addEventListener('click', () => {
      if (!report || busy || updatesLocked) return;
      selectedIds = selectableIdsForMode(report.items, 'all');
      renderList();
      updateSummary();
    });

    $('cache-select-none')?.addEventListener('click', () => {
      if (busy || updatesLocked) return;
      selectedIds = new Set();
      renderList();
      updateSummary();
    });

    $('cache-show-empty')?.addEventListener('change', event => {
      showEmpty = event.target.checked;
      renderList();
      updateSummary();
    });

    $('cache-pick-folder')?.addEventListener('click', async () => {
      try {
        const picked = await open({
          directory: true,
          multiple: false,
          title: 'Pilih folder pantauan cache',
        });
        if (typeof picked === 'string' && picked) {
          $('cache-custom-path').value = picked;
          const err = $('cache-custom-error');
          err.hidden = true;
          err.textContent = '';
        }
      } catch (error) {
        const err = $('cache-custom-error');
        err.textContent = `Tidak bisa memilih folder: ${error}`;
        err.hidden = false;
      }
    });

    $('cache-custom-cancel')?.addEventListener('click', () => {
      $('cache-custom-dialog')?.close('cancel');
    });

    $('cache-custom-form')?.addEventListener('submit', async event => {
      event.preventDefault();
      if (!native || busy || updatesLocked) return;
      const folderPath = $('cache-custom-path').value.trim();
      const folderName = $('cache-custom-name').value.trim();
      const cleanable = $('cache-custom-mode-clean').checked;
      const errEl = $('cache-custom-error');
      const saveBtn = $('cache-custom-save');

      if (!folderPath) {
        errEl.textContent = 'Pilih folder terlebih dahulu.';
        errEl.hidden = false;
        return;
      }

      errEl.hidden = true;
      saveBtn.disabled = true;
      busy = true;
      busyLabel = 'Menambahkan folder pantauan…';
      updateSummary();
      try {
        report = await invoke('add_custom_cache_folder', {
          name: folderName || null,
          path: folderPath,
          cleanable,
        });
        selectedIds = pruneSelection(report.items, selectedIds);
        $('cache-custom-dialog').close('saved');
        notify('Folder pantauan berhasil ditambahkan.', 'success');
      } catch (error) {
        errEl.textContent = String(error);
        errEl.hidden = false;
      } finally {
        saveBtn.disabled = false;
        busy = false;
        busyLabel = '';
        renderAll();
      }
    });
  }

  bindEvents();
  renderAll();

  return {
    onShow() {
      if (native && !scannedOnce && !busy) {
        scan(true);
      } else {
        renderAll();
      }
    },
    isBusy: () => busy,
    notify,
    setUpdatesLocked(value) {
      updatesLocked = value;
      renderAll();
    },
  };
}
