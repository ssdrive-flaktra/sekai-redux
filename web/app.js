'use strict';

const byId = id => document.getElementById(id);
const limit = 25;
let token = '';
let bundleOffset = 0;
let recordOffset = 0;
let selectedView = 'dashboard';
let overview;
let tables = [];
let editing;
const adminSessionKey = 'sekai-redux-admin-session';

function session(key, value) {
  try {
    if (value === undefined) return sessionStorage.getItem(key);
    if (value === null) sessionStorage.removeItem(key);
    else sessionStorage.setItem(key, value);
  } catch { /* ??? */ }
}

function element(tag, text) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  return node;
}

function button(label, action) {
  const node = element('button', label);
  node.type = 'button';
  node.addEventListener('click', action);
  return node;
}

function status(text, failed = false) {
  const box = byId('status');
  box.textContent = text;
  box.classList.toggle('bad', failed);
  box.hidden = !text;
}

async function api(path, options = {}) {
  const { raw, blob, ...request } = options;
  const headers = new Headers(request.headers);
  const requestToken = token;
  headers.set('Authorization', `Bearer ${requestToken}`);
  const response = await fetch(`/admin/api${path}`, { ...request, headers, cache: 'no-store' });
  if (blob && response.ok) return response.blob();
  const text = await response.text();
  if (raw && response.ok) return text;
  let data;
  try { data = JSON.parse(text); } catch { data = null; }
  if (response.status === 401 && requestToken === token) signOut();
  if (!response.ok) throw new Error(data?.error || text || `HTTP ${response.status}`);
  return data;
}

function bind(id, event, work) {
  byId(id).addEventListener(event, async action => {
    action.preventDefault();
    const control = action.submitter || action.currentTarget;
    if (control.disabled) return;
    control.disabled = true;
    try { await work(); } catch (error) { status(error.message, true); }
    finally { control.disabled = control.dataset.keepDisabled === 'true'; }
  });
}

function json(method, data) {
  return { method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) };
}

function signOut() {
  token = '';
  session(adminSessionKey, null);
  byId('token').value = '';
  byId('app').hidden = true;
  byId('logout').hidden = true;
  byId('login').hidden = false;
  byId('record-edit').hidden = true;
  byId('player-edit').hidden = true;
  closePlayerCards();
  currentPlayer = undefined;
  byId('player-rows').replaceChildren();
  tables = [];
  editing = undefined;
  byId('bundle-rows').replaceChildren();
  byId('record-rows').replaceChildren();
  resetClientData();
  resetSongEditor();
  resetCollectibles();
  resetUnits();
  resetCharacters();
  resetTips();
  status('');
}

async function refreshOverview() {
  overview = await api('/overview');
  byId('overview').textContent = `data ver ${overview.data_version} asset ver ${overview.asset_version}`;
}

async function publishVersion(target) {
  if (!overview) return;
  const { data_version, asset_version } = overview;
  await api('/versions', json('POST', { target, expected: { data_version, asset_version } }));
  await refreshOverview();
  // its deprecated but it works
  status(`published ${target} version ${overview[`${target}_version`]}`);
}

for (const target of ['data', 'asset']) {
  bind(`bump-${target}-version`, 'click', () => publishVersion(target));
}

async function view(name) {
  if (selectedView === 'master' && !discardRecord()) return;
  if (selectedView === 'client-data' && !discardClientEdit()) return;
  if (selectedView === 'music-editor' && !discardSongEdit()) return;
  if (selectedView === 'collectibles' && !discardCollectibleEdit()) return;
  if (selectedView === 'units' && !discardUnitEdit()) return;
  if (selectedView === 'characters' && !discardCharacterEdit()) return;
  if (selectedView === 'tips' && !discardTipEdit()) return;
  selectedView = name;
  session('sekai-redux-view', name);
  for (const control of document.querySelectorAll('[data-view]')) {
    const active = control.dataset.view === name;
    byId(control.dataset.view).hidden = !active;
    if (active) control.setAttribute('aria-current', 'page');
    else control.removeAttribute('aria-current');
  }
  if (name === 'dashboard') await browseDashboard();
  if (name === 'bundles') await bundles();
  if (name === 'master') await browseMaster();
  if (name === 'units') await browseUnits();
  if (name === 'characters') await browseCharacters();
  if (name === 'client-data') await browseClientData();
  if (name === 'music') { await templates(); await browseSongImport(); }
  if (name === 'music-editor') await browseSongs();
  if (name === 'collectibles') await browseCollectibles();
  if (name === 'tips') await browseTips();
  if (name === 'public-content') await browsePublicContent();
  if (name === 'players') await players();
}

async function openAdmin() {
  await refreshOverview();
  session(adminSessionKey, token);
  byId('token').value = '';
  byId('login').hidden = true;
  byId('app').hidden = false;
  byId('logout').hidden = false;
  const previous = session('sekai-redux-view');
  await view([...document.querySelectorAll('[data-view]')].some(button => button.dataset.view === previous) ? previous : 'dashboard');
}

bind('login-form', 'submit', async () => {
  token = byId('token').value.trim();
  await openAdmin();
});
byId('logout').addEventListener('click', signOut);
for (const control of document.querySelectorAll('[data-view]')) {
  control.addEventListener('click', async () => {
    status('');
    try { await view(control.dataset.view); } catch (error) { status(error.message, true); }
  });
}

const platform = () => byId('platform').value;
if (session('sekai-redux-platform') === 'android') byId('platform').value = 'android';
const restoreBundleQuery = () => { byId('bundle-query').value = session(`sekai-redux-query-${platform()}`) || ''; };
restoreBundleQuery();
byId('bundle-query').addEventListener('input', () => session(`sekai-redux-query-${platform()}`, byId('bundle-query').value));
const assetPath = section => `/assets/${platform()}${section}`;
const indexPath = () => `${assetPath('/index')}?replace=${byId('replace-index').checked}`;
let bundleGeneration = 0;

async function bundles() {
  const generation = ++bundleGeneration;
  const activePlatform = platform();
  const options = overview.platforms[activePlatform];
  byId('bundle-detail').hidden = true;
  byId('bundle-detail-actions').hidden = true;
  selectedBundle = undefined;
  byId('bundle-rows').replaceChildren();
  byId('bundle-prev').disabled = true;
  byId('bundle-next').disabled = true;
  byId('pull-index').disabled = !options.can_pull;
  byId('fetch').disabled = !options.can_fetch || options.indexed === null;
  byId('start-bulk').disabled = true;
  if (options.indexed === null) {
    byId('bundle-summary').textContent = options.can_pull ? 'please import master files' : 'please import an asset index';
    await showBulk();
    return;
  }
  const query = new URLSearchParams({ q: byId('bundle-query').value, offset: bundleOffset, limit });
  if (byId('master-only').checked) query.set('source', 'master');
  byId('bundle-summary').textContent = 'Loading bundles...';
  const { rows, total, master_count: masterCount } = await api(assetPath(`?${query}`));
  if (generation !== bundleGeneration || selectedView !== 'bundles' || !token) return;
  byId('bundle-summary').textContent = `${total.toLocaleString()} matching entries${masterCount === null ? '' : ` - ${masterCount.toLocaleString()} indexed master suite references`}`;
  const content = rows.map(({ entry, cached, tables: references }) => {
    const row = element('tr');
    const check = element('input');
    check.type = 'checkbox';
    check.value = entry.bundleName;
    check.setAttribute('aria-label', `Select ${entry.bundleName}`);
    const show = button('Details', () => {
      const detail = byId('bundle-detail');
      detail.textContent = `${references?.length ? `Master tables: ${references.join(', ')}\n\n` : ''}${JSON.stringify(entry, null, 2)}`;
      detail.hidden = false;
      selectedBundle = entry;
      byId('download-bundle').disabled = !cached;
      byId('bundle-detail-actions').hidden = false;
      byId('entry').value = JSON.stringify(entry, null, 2);
    });
    row.append(element('td'), element('td', entry.bundleName), element('td', `${Number(entry.fileSize).toLocaleString()} B`), element('td', cached ? 'Cached' : 'Missing'), element('td'));
    row.firstChild.append(check);
    row.lastChild.append(show);
    return row;
  });
  byId('bundle-rows').replaceChildren(...content);
  byId('bundle-prev').disabled = bundleOffset === 0;
  byId('bundle-next').disabled = bundleOffset + limit >= total;
  await showBulk();
}

async function resetBundles() { bundleOffset = 0; await bundles(); }
bind('platform', 'change', async () => { session('sekai-redux-platform', platform()); restoreBundleQuery(); await resetBundles(); });
bind('master-only', 'change', resetBundles);
byId('bundle-apply').addEventListener('click', () => resetBundles().catch(error => status(error.message, true)));
byId('bundle-prev').addEventListener('click', () => { bundleOffset = Math.max(0, bundleOffset - limit); bundles().catch(error => status(error.message, true)); });
byId('bundle-next').addEventListener('click', () => { bundleOffset += limit; bundles().catch(error => status(error.message, true)); });
bind('fetch', 'click', async () => {
  const names = Array.from(byId('bundle-rows').querySelectorAll('input:checked'), input => input.value);
  if (!names.length) throw new Error('Select at least one bundle');
  status(`Fetching ${names.length} selected bundles...`);
  const { results } = await api(assetPath('/fetch'), json('POST', { names, dependencies: byId('with-deps').checked }));
  await bundles();
  const failed = results.filter(row => row.status === 'failed');
  const warnings = results.filter(row => row.warning);
  const details = [...failed.map(row => `${row.name}: ${row.error}`), ...warnings.map(row => `${row.name}: ${row.warning}`)];
  status(`${results.length - failed.length} ready, ${failed.length} failed, ${warnings.length} warnings.${details.length ? `\n${details.join('\n')}` : ''}`, failed.length > 0);
});

const terminalJobs = new Map();
async function showBulk() {
  const target = platform();
  const options = overview?.platforms[target];
  if (!options || !token || selectedView !== 'bundles') return;
  const job = await api(`/assets/${target}/bulk`);
  if (!token || selectedView !== 'bundles' || platform() !== target) return;
  const box = byId('bulk-progress');
  byId('bulk-job').hidden = !job;
  byId('start-bulk').disabled = !options.can_fetch || (options.indexed === null && !options.can_pull) || Boolean(job?.active);
  byId('stop-bulk').hidden = !job?.active || job.stopping;
  if (job) {
    const states = { queued: 'Queued', importing_index: 'Importing index', matching_master: 'Matching master data', downloading: 'Downloading', finished: 'Finished', failed: 'Failed', stopped: 'Stopped', interrupted: 'Interrupted' };
    const state = job.active && job.stopping ? 'Stopping' : states[job.phase];
    const meter = byId('bulk-meter');
    meter.max = job.total || 1;
    if (job.total || !job.active) meter.value = job.fetched + job.cached + job.failed;
    else meter.removeAttribute('value');
    box.textContent = `${state} - ${job.query || 'All master matches'}\n${job.fetched} downloaded - ${job.cached} cached - ${job.failed} failed - ${job.total} planned`;
    if (job.warned) box.textContent += ` - ${job.warned} size warnings`;
    if (job.message) box.textContent += `\n${job.message}`;
    if (job.errors.length) box.textContent += `\n${job.errors.map(row => `${row.name}: ${row.error}`).join('\n')}`;
    if (job.warnings?.length) box.textContent += `\n${job.warnings.map(row => `Warning: ${row.name}: ${row.warning}`).join('\n')}`;
    if (!job.active && terminalJobs.get(target) !== job.id) {
      terminalJobs.set(target, job.id);
      await refreshOverview();
      if (token && selectedView === 'bundles' && target === platform()) await bundles();
    }
  }
}
bind('start-bulk', 'click', async () => {
  const q = byId('bundle-query').value;
  const dependencies = byId('with-deps').checked;
  if (!window.confirm(`Fetch ${q ? `indexed master bundles matching "${q}"` : 'all indexed master bundles'} for ${platform()}${dependencies ? '(dependencies included)' : ''}?`)) return;
  await api(assetPath('/bulk'), json('POST', { q, dependencies }));
  status('Starting asset download');
  await showBulk();
});
bind('stop-bulk', 'click', async () => {
  await api(assetPath('/bulk'), { method: 'DELETE' });
  status('Stopping asset dl');
  await showBulk();
});
setInterval(() => showBulk().catch(error => status(error.message, true)), 2500);

async function indexSaved(result) {
  await refreshOverview();
  await resetBundles();
  byId('replace-index').checked = false;
  status(`Imported ${result.imported.toLocaleString()} bundle entries`);
}
bind('index-form', 'submit', async () => {
  status('Importing file...');
  await indexSaved(await api(indexPath(), { method: 'PUT', body: byId('index-file').files[0] }));
});
bind('pull-index', 'click', async () => {
  status('Pulling configured asset index...');
  await indexSaved(await api(indexPath(), { method: 'POST' }));
});
byId('entry-template').addEventListener('click', () => {
  byId('entry').value = JSON.stringify({ bundleName: 'music/jacket/jacket_s_example', cacheFileName: '', cacheDirectoryName: '', category: 'Music', hash: '', crc: 0, fileSize: 0, dependencies: [], isBuiltin: false }, null, 2);
});
let selectedBundle;
function saveDownload(blob, filename) {
  const url = URL.createObjectURL(blob);
  const link = element('a');
  link.href = url;
  link.download = filename;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
bind('download-entry', 'click', async () => {
  if (!selectedBundle) return;
  const filename = selectedBundle.bundleName.split('/').at(-1);
  saveDownload(new Blob([JSON.stringify(selectedBundle, null, 2)], { type: 'application/json' }), `${filename}.json`);
});
bind('download-bundle', 'click', async () => {
  if (!selectedBundle) return;
  const path = selectedBundle.bundleName.split('/').map(encodeURIComponent);
  const blob = await api(assetPath(`/object/${path.join('/')}`), { blob: true });
  saveDownload(blob, `${decodeURIComponent(path.at(-1))}.bundle`);
});
bind('bundle-entry-file', 'change', async () => {
  const input = byId('bundle-entry-file');
  if (input.files.length) byId('entry').value = JSON.stringify(JSON.parse(await input.files[0].text()), null, 2);
  input.value = '';
});

async function uploadBundle(target, entry, file) {
  if (entry.fileSize !== file.size) {
    const hasWrapperSize = file.size >= 132 && entry.fileSize === file.size - 4;
    const isWrapped = hasWrapperSize
      && new DataView(await file.slice(0, 4).arrayBuffer()).getUint32(0, true) === 0x10;
    if (!isWrapped) {
      throw new Error(`fileSize must match the upload (${file.size} bytes), check you repacked correctly from editor`);
    }
  }
  const metadata = JSON.stringify(entry).replace(/[^\u0020-\u007e]/g, c => `\\u${c.charCodeAt(0).toString(16).padStart(4, '0')}`);
  return api(`/assets/${target}/upload`, { method: 'PUT', headers: { 'X-Bundle-Entry': metadata }, body: file });
}

bind('upload-form', 'submit', async () => {
  const entry = JSON.parse(byId('entry').value);
  const file = byId('bundle-file').files[0];
  status(`Uploading ${entry.bundleName}...`);
  await uploadBundle(platform(), entry, file);
  await refreshOverview();
  await bundles();
  status(`Uploaded ${entry.bundleName}`);
});

async function browseMaster() {
  if (!tables.length) {
    byId('record-summary').textContent = 'Reading...';
    tables = await api('/master/tables');
    const preferred = session('sekai-redux-master-table') || 'musics';
    byId('table-filter').value = '';
    tableOptions(preferred);
  }
  await records();
}

function selectedTable() {
  return tables.find(table => table.name === byId('table').value);
}

function tableOptions(preferred) {
  const query = byId('table-filter').value.trim().toLowerCase();
  const matches = tables.filter(table => table.name.toLowerCase().includes(query));
  const placeholder = element('option', matches.length ? 'Choose a table' : 'No matching tables');
  placeholder.value = '';
  const current = tables.find(table => table.name === preferred);
  if (current && !matches.includes(current)) matches.unshift(current);
  const options = matches.map(table => {
    const option = element('option', `${table.name} - split ${table.split.slice(0, 2)}`);
    option.value = table.name;
    return option;
  });
  byId('table').replaceChildren(placeholder, ...options);
  byId('table').value = matches.some(table => table.name === preferred) ? preferred : matches[0]?.name || '';
}

const tablePath = ({ split, name }) => `/master/table/${encodeURIComponent(split)}/${encodeURIComponent(name)}`;
let recordGeneration = 0;
let editorGeneration = 0;
async function records() {
  const generation = ++recordGeneration;
  const table = selectedTable();
  closeEditor();
  for (const control of document.querySelectorAll('[data-master-table]')) {
    control.disabled = !tables.some(available => available.name === control.dataset.masterTable);
    control.setAttribute('aria-pressed', String(control.dataset.masterTable === table?.name));
  }
  byId('edit-table-value').hidden = true;
  byId('new-record').hidden = true;
  byId('table-value').hidden = true;
  byId('record-rows').replaceChildren();
  byId('record-prev').disabled = true;
  byId('record-next').disabled = true;
  if (!table) {
    byId('record-summary').textContent = tables.length ? 'Choose a table' : 'Import master files using the cli please';
    return;
  }
  session('sekai-redux-master-table', table.name);
  const query = new URLSearchParams({ q: byId('record-query').value, offset: recordOffset, limit });
  byId('record-summary').textContent = 'Loading records...';
  const page = await api(`${tablePath(table)}?${query}`);
  if (generation !== recordGeneration || selectedView !== 'master' || !token) return;
  if (!page.rows) {
    byId('table-value').textContent = JSON.stringify(page.value, null, 2);
    byId('table-value').hidden = false;
    byId('edit-table-value').hidden = false;
    byId('record-summary').textContent = 'Single table value';
    return;
  }
  byId('new-record').hidden = false;
  byId('record-summary').textContent = `${page.total.toLocaleString()} matching records`;
  for (const { index, id, label } of page.rows) {
    const row = element('tr');
    row.append(element('td', index + 1), element('td', id ?? '-'), element('td', label ?? ''), element('td'));
    row.lastChild.append(
      button('Edit', () => openRecord(table, index, id).catch(error => status(error.message, true))),
      ' ',
      button('Duplicate', () => openRecord(table, index, id, true).catch(error => status(error.message, true))),
      ' ',
      button('Delete', async event => {
        const control = event.currentTarget;
        if (!discardRecord()) return;
        const title = [id ? `ID ${id}` : `row ${index + 1}`, label].filter(Boolean).join(' - ');
        if (!window.confirm(`Delete ${title} from ${table.name}? Other records could still refer to this row so be careful!`)) return;
        control.disabled = true;
        try {
          await api(tablePath(table), json('DELETE', { revision: page.revision, row: index }));
          if (generation === recordGeneration && selectedView === 'master' && table === selectedTable()) {
            if (page.rows.length === 1) recordOffset = Math.max(0, recordOffset - limit);
            await records();
          }
          status('Deleted row.');
        } catch (error) {
          status(error.message, true);
        } finally {
          control.disabled = false;
        }
      }),
    );
    byId('record-rows').append(row);
  }
  byId('record-prev').disabled = recordOffset === 0;
  byId('record-next').disabled = recordOffset + limit >= page.total;
}

const primaryFields = {
  musics: ['title', 'pronunciation', 'lyricist', 'composer', 'arranger', 'assetbundleName'],
  cards: ['prefix', 'cardSkillName', 'gachaPhrase', 'flavorText', 'assetbundleName'],
  gachas: ['name', 'gachaType', 'assetbundleName', 'startAt', 'endAt'],
  gameCharacters: ['firstName', 'givenName', 'unit', 'resourceId', 'modelName', 'seq'],
  outsideCharacters: ['name', 'seq'],
};

function displayField(table, name) {
  if (table === 'cards' && name === 'prefix') return 'Card name';
  if (name === 'id') return 'Record ID';
  if (name === 'assetbundleName') return 'Asset bundle name';
  const words = name.replace(/([a-z0-9])([A-Z])/g, '$1 $2').replace(/[_-]/g, ' ');
  return words.charAt(0).toUpperCase() + words.slice(1);
}

function fieldControl(table, field, creating, fields = 'record-fields', structured = 'record-complex') {
  const { name, kind } = field;
  const complex = ['array', 'object', 'null'].includes(kind);
  const text = kind === 'text' ? JSON.parse(field.json) : field.json;
  const multiline = complex || (kind === 'text' && (text.includes('\n') || text.length > 120));
  const label = element('label', displayField(table, name));
  const control = element(multiline ? 'textarea' : 'input');
  if (multiline) control.rows = complex ? 6 : 3;
  if (kind === 'boolean') {
    control.type = 'checkbox';
    control.checked = text === 'true';
  } else {
    control.value = text;
    if (kind === 'integer') control.inputMode = 'numeric';
    if (kind === 'number') control.inputMode = 'decimal';
    if (complex || control.inputMode) control.spellcheck = false;
  }
  if (name === 'id') control.disabled = !creating;
  label.append(control, element('span', `${name} - ${kind}`));
  label.lastChild.className = 'record-field-name';
  byId(complex ? structured : fields).append(label);
  const read = () => kind === 'boolean' ? control.checked : control.value;
  return { name, kind, read, initial: read() };
}

function updateMode() {
  const raw = editing.mode === 'json';
  byId('record-fields').hidden = raw;
  byId('record-structured').hidden = raw || !byId('record-complex').childElementCount;
  byId('record-json-label').hidden = !raw;
  byId('record-mode').textContent = raw ? 'Field editor' : 'Advanced JSON';
  byId('record-note').textContent = editing.creating
    ? raw ? 'Enter json' : 'Edit the template values to create a row.'
    : raw ? 'Saving JSON replaces this record' : 'Only changed fields are saved, arrays and objects are still json (look down)';
}

async function openRecord(table, row, id, creating = false) {
  if (!table || !discardRecord()) return;
  const generation = ++editorGeneration;
  const target = creating ? `new${row === null ? '' : `?template=${row}`}` : row ?? 'value';
  const details = await api(`${tablePath(table)}/record/${target}`);
  if (generation !== editorGeneration || table !== selectedTable() || selectedView !== 'master' || !token) return;
  byId('record-fields').replaceChildren();
  byId('record-complex').replaceChildren();
  byId('record-structured').open = false;
  byId('record-json').value = details.json;
  byId('record-mode').hidden = !details.fields?.length;
  const givenOrder = Object.hasOwn(primaryFields, table.name) ? primaryFields[table.name] : ['title', 'name', 'displayName'];
  const order = creating ? ['id', ...givenOrder] : [...givenOrder, 'id'];
  const rank = name => { const index = order.indexOf(name); return index < 0 ? order.length : index; };
  const fieldSpecs = (details.fields || []).sort((a, b) => rank(a.name) - rank(b.name));
  const fields = fieldSpecs.map(field => fieldControl(table.name, field, creating));
  editing = { table, row, creating, ...details, fields, fieldSpecs, mode: fields.length ? 'fields' : 'json' };
  const ref = row === null ? 'table value' : id ? `ID ${id}` : `row ${row + 1}`;
  byId('edit-label').textContent = creating
    ? `Add row to ${table.name}${row === null ? '' : ` from ${ref}`}`
    : `${table.name} - ${ref}${details.label ? ` - ${details.label}` : ''}`;
  byId('record-save').textContent = creating ? 'Add row' : 'Save record';
  byId('record-feedback').hidden = true;
  byId('record-edit').hidden = false;
  updateMode();
  byId('edit-label').focus();
}

function dirtyRecord() {
  if (!editing) return false;
  return editing.mode === 'json' ? byId('record-json').value !== editing.json : editing.fields.some(field => field.read() !== field.initial);
}

function closeEditor() {
  editorGeneration += 1;
  editing = undefined;
  byId('record-edit').hidden = true;
}

function discardRecord() { return !dirtyRecord() || window.confirm('Discard unsaved changes to this record?'); }

async function searchMaster(offset) {
  if (!discardRecord()) return;
  recordOffset = offset;
  await records();
}

byId('table-filter').addEventListener('input', () => tableOptions(byId('table').value));
bind('table', 'change', async () => {
  if (!discardRecord()) { byId('table').value = editing.table.name; return; }
  recordOffset = 0;
  byId('record-query').value = '';
  await records();
});
for (const control of document.querySelectorAll('[data-master-table]')) {
  control.addEventListener('click', async () => {
    if (!discardRecord()) return;
    byId('table-filter').value = '';
    tableOptions(control.dataset.masterTable);
    byId('record-query').value = '';
    recordOffset = 0;
    try { await records(); } catch (error) { status(error.message, true); }
  });
}
bind('record-search', 'submit', () => searchMaster(0));
byId('record-prev').addEventListener('click', () => searchMaster(Math.max(0, recordOffset - limit)).catch(error => status(error.message, true)));
byId('record-next').addEventListener('click', () => searchMaster(recordOffset + limit).catch(error => status(error.message, true)));
bind('edit-table-value', 'click', () => openRecord(selectedTable(), null));
bind('new-record', 'click', () => openRecord(selectedTable(), null, null, true));
byId('discard-edit').addEventListener('click', () => { if (discardRecord()) closeEditor(); });
byId('record-mode').addEventListener('click', () => {
  if (!editing || !discardRecord()) return;
  const { table } = editing;
  const raw = editing.mode === 'fields';
  byId('record-json').value = editing.json;
  if (raw && dirtyRecord()) {
    byId('record-fields').replaceChildren();
    byId('record-complex').replaceChildren();
    editing.fields = editing.fieldSpecs.map(field => fieldControl(table.name, field, editing.creating));
  }
  editing.mode = raw ? 'json' : 'fields';
  updateMode();
});

function fieldPatch(fields = editing.fields) {
  return fields.filter(field => field.read() !== field.initial).map(({ name, kind, read }) => {
    const input = read();
    const raw = ['text', 'boolean'].includes(kind) ? JSON.stringify(input) : input.trim();
    try { JSON.parse(raw); } catch { throw new Error(`${name} needs a valid ${kind} value.`); }
    return `${JSON.stringify(name)}:${raw}`;
  });
}

bind('record-edit', 'submit', async () => {
  if (!editing) return;
  const record = editing;
  const { table, revision, row, mode, creating } = record;
  const feedback = byId('record-feedback');
  feedback.hidden = true;
  if (!creating && !dirtyRecord()) return;
  let result;
  try {
    const raw = mode === 'json';
    const value = byId('record-json').value;
    if (raw) JSON.parse(value);
    const document = raw ? `"value":${value}` : `"fields":{${fieldPatch().join(',')}}`;
    result = await api(tablePath(table), {
      method: creating ? 'POST' : raw ? 'PUT' : 'PATCH', headers: { 'Content-Type': 'application/json' },
      body: `{"revision":${JSON.stringify(revision)},"${creating ? 'template' : 'row'}":${row},${document}}`,
    });
  } catch (error) {
    if (editing !== record) return;
    feedback.textContent = error.message;
    feedback.hidden = false;
    return;
  }
  if (editing === record && selectedView === 'master') {
    if (creating) {
      byId('record-query').value = '';
      recordOffset = Math.floor(result.index / limit) * limit;
    }
    await records();
  }
  status(creating ? 'Added row.' : 'Saved record.');
});

async function templates() {
  const result = await api('/master/music');
  const select = byId('song-template');
  const oldValue = select.value;
  select.replaceChildren(...result.templates.map(song => {
    const option = element('option', `#${song.id} - ${song.title} - ${song.jacket} (release ${song.releaseConditionId})`);
    option.value = song.id;
    return option;
  }));
  const custom = byId('custom-song-template');
  const selected = custom.value;
  custom.replaceChildren(...result.templates.map(song => {
    const option = element('option', `#${song.id} - ${song.title}`);
    option.value = song.id;
    return option;
  }));
  if ([...custom.options].some(option => option.value === selected)) custom.value = selected;
  else if ([...custom.options].some(option => option.value === '11')) custom.value = '11';
  if (!byId('custom-song-id').value) byId('custom-song-id').value = result.next_id;
  if ([...select.options].some(option => option.value === oldValue)) select.value = oldValue;
  if (!byId('song-id').value) byId('song-id').value = result.next_id;
  preview();
}

function preview() {
  const id = byId('song-id').value;
  byId('song-preview').textContent = `Paths: music/jacket/${byId('song-jacket').value || '...'} - music/short/${byId('song-audio').value || '...'} - music/music_score/${id ? id.padStart(4, '0') + '_01' : '...'}`;
}

const difficultyNames = ['easy', 'normal', 'hard', 'expert', 'master', 'append'];
let songImportJob;
let songImportTimer;
let songImportUploading = false;
for (const name of difficultyNames) {
  const row = element('div');
  row.dataset.difficulty = name;
  const label = element('label', `${name} level`);
  const level = document.createElement('input');
  level.type = 'number'; level.min = '1'; level.max = '99'; level.value = '25'; level.required = true;
  level.defaultValue = '25';
  level.setAttribute('aria-label', `${name} level`);
  label.append(level);
  const chartLabel = element('label', name === 'master' ? 'Master chart' : `${name} chart`); // this is extremely stupid
  const chart = document.createElement('input');
  chart.type = 'file'; chart.accept = '.sus'; chart.required = name === 'master';
  chart.id = name === 'master' ? 'custom-song-chart' : `custom-song-chart-${name}`;
  chart.setAttribute('aria-label', `${name} SUS`);
  chartLabel.append(chart); row.append(label, chartLabel);
  byId('custom-song-difficulties').append(row);
}

function renderSongImport(job) {
  songImportJob = job;
  const running = job && ['templates', 'generating', 'publishing'].includes(job.phase);
  const pending = job && ['uploading', 'failed', 'interrupted'].includes(job.phase);
  const statusNode = byId('custom-song-status');
  statusNode.replaceChildren();
  if (job) {
    statusNode.append(element('p', `#${job.input.music_id}: ${job.phase}: ${job.message}`));
    if (pending) statusNode.append(element('p', `Uploaded: ${job.files.join(', ') || 'none'}.`));
    if (job.result) {
      statusNode.append(element('p', `${job.result.notes} notes and ${job.result.duration.toFixed(2)} seconds`));
      if (job.result.lead_in_seconds !== undefined) statusNode.append(element('p', `playback duration: ${job.result.gameplay_duration.toFixed(2)}`));
      for (const [name, chart] of Object.entries(job.result.charts || {})) statusNode.append(element('p', `${name}: ${chart.notes} notes, ${chart.uses_master ? 'fallback' : 'provided chart'}.`));
      for (const warning of job.result.warnings || []) statusNode.append(element('p', warning));
      byId('gift-music').value = job.input.music_id;
    }
  }
  for (const id of ['id', 'title', 'artist', 'template', 'publish', 'lead-in', 'tail']) byId(`custom-song-${id}`).disabled = !!job || songImportUploading;
  for (const control of byId('custom-song-difficulties').querySelectorAll('input[type=number]')) control.disabled = !!job || songImportUploading;
  for (const kind of ['audio', 'jacket']) {
    const control = byId(`custom-song-${kind}`);
    control.disabled = !!running || job?.phase === 'done' || songImportUploading;
    control.required = !job?.files.includes(kind);
  }
  for (const name of difficultyNames) {
    const control = byId(name === 'master' ? 'custom-song-chart' : `custom-song-chart-${name}`);
    control.disabled = !!running || job?.phase === 'done' || songImportUploading;
    control.required = name === 'master' && !(job?.files.includes('chart_master') || job?.files.includes('chart'));
  }
  byId('custom-song-submit').disabled = !!running || job?.phase === 'done' || songImportUploading;
  byId('custom-song-submit').dataset.keepDisabled = String(byId('custom-song-submit').disabled);
  byId('custom-song-submit').textContent = pending ? 'Upload missing files' : 'Upload';
  byId('custom-song-retry').hidden = !pending || !(job.files.includes('audio') && job.files.includes('jacket') && (job.files.includes('chart_master') || job.files.includes('chart')));
  byId('custom-song-retry').disabled = songImportUploading;
  byId('custom-song-discard').hidden = !job || !!running;
  byId('custom-song-discard').disabled = songImportUploading;
}

async function browseSongImport() {
  clearTimeout(songImportTimer);
  const { job } = await api('/music-import');
  if (selectedView !== 'music' || !token || songImportUploading) return;
  if (job) {
    for (const field of ['id', 'title', 'artist', 'template', 'publish']) {
      const control = byId(`custom-song-${field}`);
      const value = job.input[{id:'music_id',template:'template_id'}[field] || field];
      if (field === 'publish') control.checked = value; else control.value = value;
    }
    byId('custom-song-lead-in').value = job.input.lead_in_seconds ?? 9;
    byId('custom-song-tail').value = job.input.tail_silence_seconds ?? 1;
    for (const row of byId('custom-song-difficulties').children) {
      const found = job.input.difficulties.find(d => d.name === row.dataset.difficulty)
        || job.input.difficulties.find(d => d.name === 'master') || job.input.difficulties[0];
      if (found) row.querySelector('input[type=number]').value = found.level;
    }
  }
  const previousPhase = songImportJob?.phase;
  renderSongImport(job);
  if (job?.phase === 'done' && previousPhase !== 'done') await refreshOverview();
  if (job && ['templates','generating','publishing'].includes(job.phase)) {
    songImportTimer = setTimeout(() => browseSongImport().catch(error => status(error.message, true)), 2000);
  }
}

bind('custom-song-form', 'submit', async () => {
  songImportUploading = true;
  clearTimeout(songImportTimer);
  try {
    let job = songImportJob;
    if (!job) {
      const difficulties = [...byId('custom-song-difficulties').children].map(row =>
        ({name:row.dataset.difficulty,level:Number(row.querySelector('input[type=number]').value)}));
      if (!difficulties.length) throw new Error('Select at least one difficulty.');
      ({ job } = await api('/music-import', json('POST', {
        music_id:Number(byId('custom-song-id').value), title:byId('custom-song-title').value,
        artist:byId('custom-song-artist').value, template_id:Number(byId('custom-song-template').value),
        difficulties, publish:byId('custom-song-publish').checked, lead_in_seconds:Number(byId('custom-song-lead-in').value),
        tail_silence_seconds:Number(byId('custom-song-tail').value),
      })));
    }
    renderSongImport(job);
    for (const [kind, id, limit] of [['audio','custom-song-audio',128], ...difficultyNames.map(name => [`chart_${name}`,name === 'master' ? 'custom-song-chart' : `custom-song-chart-${name}`,16]), ['jacket','custom-song-jacket',32]]) {
      const file = byId(id).files[0];
      if (file) {
        if (!file.size || file.size > limit*1024*1024) throw new Error(`${kind} must contain 1 byte to ${limit} MiB.`);
        status(`Uploading ${kind}...`);
        ({job} = await api(`/music-import/${job.id}/source/${kind}`, {method:'PUT',headers:{'Content-Type':'application/octet-stream'},body:file}));
        renderSongImport(job);
      }
    }
    ({job} = await api(`/music-import/${job.id}/start`, json('POST', {})));
    renderSongImport(job);
  } finally {
    songImportUploading = false;
    await browseSongImport();
  }
});
bind('custom-song-retry', 'click', async () => {
  if (!songImportJob) return;
  await api(`/music-import/${songImportJob.id}/start`, json('POST', {}));
  await browseSongImport();
});
bind('custom-song-discard', 'click', async () => {
  await api('/music-import', {method:'DELETE'});
  byId('custom-song-form').reset();
  byId('custom-song-id').value = '';
  renderSongImport(null);
  await templates();
});

function difficulty() {
  const parent = byId('difficulty-rows');
  if (parent.children.length >= difficultyNames.length) return;
  const row = element('div');
  row.className = 'difficulty';
  const select = element('select');
  for (const name of difficultyNames) select.append(element('option', name));
  const used = new Set([...parent.querySelectorAll('select')].map(input => input.value));
  select.value = difficultyNames.find(name => !used.has(name)) || 'easy';
  function number(max) {
    const input = element('input');
    input.type = 'number'; input.required = true; input.min = 1; input.max = max;
    return input;
  }
  for (const [name, control] of [['Difficulty', select], ['Level', number(99)], ['Note count', number(100000)]]) {
    const label = element('label', name);
    label.append(control);
    row.append(label);
  }
  row.append(button('Remove', () => { if (parent.children.length > 1) row.remove(); }));
  parent.append(row);
}
difficulty();
byId('add-difficulty').addEventListener('click', difficulty);
for (const id of ['song-id', 'song-jacket', 'song-audio']) byId(id).addEventListener('input', preview);
bind('song-form', 'submit', async () => {
  const difficulties = [...byId('difficulty-rows').children].map(row => {
    const [level, notes] = [...row.querySelectorAll('input')].map(input => Number(input.value));
    return { name: row.querySelector('select').value, level, notes };
  });
  const result = await api('/master/music', json('POST', {
    template_id: Number(byId('song-template').value), music_id: Number(byId('song-id').value),
    title: byId('song-title').value, jacket: byId('song-jacket').value.trim(), audio: byId('song-audio').value.trim(), difficulties,
  }));
  const output = byId('song-result');
  output.hidden = false;
  output.textContent = `Created music #${result.musicId} and vocal #${result.vocalId}.\nUpload these bundles (for all platform):\n${result.bundles.join('\n')}`;
  status('Saved music entry.');
  byId('gift-music').value = result.musicId;
  byId('song-id').value = '';
  await templates();
});

bind('gift-form', 'submit', async () => {
  const playerId = byId('gift-player').value;
  const musicId = Number(byId('gift-music').value);
  const result = await api(`/players/${encodeURIComponent(playerId)}/music-gift`, json('POST', { music_id: musicId }));
  status(`Music #${musicId} gifted with id #${result.presentId}.`);
});

let playerOffset = 0;
let playerGeneration = 0;
let currentPlayer;
const balanceKeys = ['coin', 'virtual_coin', 'free_crystals', 'paid_crystals'];
const date = millis => new Date(millis).toLocaleString();

async function players() {
  const generation = ++playerGeneration;
  const query = new URLSearchParams({ q: byId('player-query').value, source: byId('player-filter').value, limit, offset: playerOffset });
  const {rows, total} = await api(`/players?${query}`);
  if (!token || selectedView !== 'players' || generation !== playerGeneration) return;
  byId('player-summary').textContent = `${total.toLocaleString()} matching players`;
  byId('player-prev').disabled = playerOffset === 0;
  byId('player-next').disabled = playerOffset + limit >= total;
  byId('player-rows').replaceChildren(...rows.map(player => {
    const row = element('tr');
    row.append(element('td', player.name), element('td', player.id), element('td', player.platform || '-'),
      element('td', date(player.last_login_at)), element('td', player.banned ? 'Banned' : 'Active'), element('td'));
    row.lastChild.append(button('Manage', async () => {
      try { renderPlayer(await api(`/players/${player.id}`)); }
      catch (error) { status(error.message, true); }
    }));
    return row;
  }));
}

function renderPlayer(player) {
  if (!token || selectedView !== 'players') return;
  if (currentPlayer?.id !== player.id) closePlayerCards();
  currentPlayer = player;
  byId('player-edit').hidden = false;
  byId('player-heading').textContent = `${player.name} - ${player.id}`;
  byId('player-details').textContent = `Registered ${date(player.registered_at)} - ${player.songs} owned songs - ${player.results} saved results - Tutorial: ${player.tutorial}${player.ban ? ` - Banned since ${date(player.ban.at)}` : ''}`;
  byId('player-name').value = player.name;
  byId('player-boost').value = player.boost;
  for (const key of balanceKeys) byId(`player-${key}`).value = player.balances[key];
  byId('player-ban-reason').value = player.ban?.reason || '';
  byId('player-ban-reason').readOnly = player.banned;
  byId('player-ban').textContent = player.banned ? 'Unban player' : 'Ban player';
}

async function updatePlayer(fields, message) {
  const player = currentPlayer;
  if (!player) return;
  const saved = await api(`/players/${player.id}`, json('PATCH', { revision: player.revision, ...fields }));
  if (currentPlayer?.id === player.id) renderPlayer(saved);
  await players();
  status(message);
}

bind('player-search', 'submit', async () => { playerOffset = 0; await players(); });
bind('player-prev', 'click', async () => { playerOffset = Math.max(0, playerOffset - limit); await players(); });
bind('player-next', 'click', async () => { playerOffset += limit; await players(); });
bind('player-edit', 'submit', async () => {
  if (!currentPlayer) return;
  const name = byId('player-name').value;
  const boost = Number(byId('player-boost').value);
  const balances = Object.fromEntries(balanceKeys.map(key => [key, Number(byId(`player-${key}`).value)]));
  const fields = {};
  if (name !== currentPlayer.name) fields.name = name;
  if (boost !== currentPlayer.boost) fields.boost = boost;
  if (balanceKeys.some(key => balances[key] !== currentPlayer.balances[key])) fields.balances = balances;
  if (!Object.keys(fields).length) { status('No player changes to save.'); return; }
  await updatePlayer(fields, 'Player settings saved.');
});
bind('player-ban', 'click', async () => {
  if (!currentPlayer) return;
  const banned = !currentPlayer.banned;
  if (banned && !window.confirm(`Ban ${currentPlayer.name} and end their session?`)) return;
  const fields = banned ? { banned, reason: byId('player-ban-reason').value } : { banned };
  await updatePlayer(fields, banned ? 'Player banned and session revoked.' : 'Player unbanned. They can sign in again.');
});
bind('player-revoke', 'click', async () => updatePlayer({ revoke_session: true }, 'Player session revoked.'));
bind('player-clear-gacha', 'click', async () => {
  if (!currentPlayer) return;
  if (!window.confirm(`Clear all gacha draw counts, bonus points, and gacha sticker balances for ${currentPlayer.name}? (THIS WILL SCREW UP GACHA PROGRESS USE FOR DEBUGGING ONLY)`)) return;
  await updatePlayer({ clear_gacha_pulls: true }, 'Gacha pull history cleared.');
});
byId('player-close').addEventListener('click', () => { currentPlayer = undefined; byId('player-edit').hidden = true; closePlayerCards(); });

let playerCardOffset = 0;
let playerCardGeneration = 0;

function closePlayerCards() {
  playerCardGeneration++;
  playerCardOffset = 0;
  byId('player-cards').hidden = true;
  byId('player-card-rows').replaceChildren();
}

async function playerCards() {
  if (!currentPlayer) return;
  const id = currentPlayer.id;
  const generation = ++playerCardGeneration;
  const query = new URLSearchParams({
    q: byId('player-card-query').value, source: byId('player-card-filter').value, limit, offset: playerCardOffset,
  });
  const { rows, total, owned, revision } = await api(`/players/${id}/cards?${query}`);
  if (currentPlayer?.id !== id || generation !== playerCardGeneration || selectedView !== 'players') return;
  if (!rows.length && playerCardOffset && total <= playerCardOffset) {
    playerCardOffset = Math.max(0, Math.floor((total - 1) / limit) * limit);
    return playerCards();
  }
  byId('player-card-summary').textContent = `${owned.toLocaleString()} owned - ${total.toLocaleString()} matching cards`;
  byId('player-card-prev').disabled = playerCardOffset === 0;
  byId('player-card-next').disabled = playerCardOffset + limit >= total;
  byId('player-card-rows').replaceChildren(...rows.map(card => {
    const row = element('tr');
    const name = card.name ? `${card.name} - #${card.id}` : `#${card.id}`;
    const ownership = card.equipped ? 'Equipped' : card.owned ? 'Owned' : 'Unowned';
    row.append(element('td', name), element('td', card.character || '-'),
      element('td', card.rarity?.replace('rarity_', '') || '-'), element('td', ownership), element('td'));
    const action = button(card.owned ? 'Remove' : 'Grant', async () => {
      if (action.disabled || currentPlayer?.id !== id) return;
      if (card.owned && !window.confirm(`Remove ${name} from this player?${card.equipped ? ' (THE PLAYER IS CURRENTLY USING THIS CARD, SERVER WILL PICK REPLACEMENT)' : ''}`)) return;
      action.disabled = true;
      try {
        const saved = await api(`/players/${id}/cards`, json('PATCH', {
          revision, [card.owned ? 'remove' : 'grant']: [card.id],
        }));
        if (currentPlayer?.id === id) currentPlayer = saved;
        await playerCards();
        const replacements = saved.replacements.map(item => `Deck ${item.deck}, slot ${item.slot}, now uses #${item.new}.`).join(' ');
        status(`${card.owned ? 'Removed' : 'Granted'} ${name}.${replacements ? ` ${replacements}` : ''}`);
      } catch (error) {
        status(error.message, true);
      } finally {
        action.disabled = false;
      }
    });
    row.lastChild.append(action);
    return row;
  }));
}

bind('player-manage-cards', 'click', async () => {
  if (!byId('player-cards').hidden) { closePlayerCards(); return; }
  byId('player-card-query').value = '';
  byId('player-card-filter').value = 'owned';
  playerCardOffset = 0;
  byId('player-cards').hidden = false;
  await playerCards();
});
bind('player-card-search', 'submit', async () => { playerCardOffset = 0; await playerCards(); });
bind('player-card-filter', 'change', async () => { playerCardOffset = 0; await playerCards(); });
bind('player-card-prev', 'click', async () => { playerCardOffset = Math.max(0, playerCardOffset - limit); await playerCards(); });
bind('player-card-next', 'click', async () => { playerCardOffset += limit; await playerCards(); });

let clientData;
let clientDataOffset = 0;
let clientDataLoad = 0;
let clientEdit;

function closeClientEdit() {
  clientEdit = undefined;
  byId('client-edit').hidden = true;
  byId('client-edit-text').value = '';
}

function discardClientEdit() {
  if (clientEdit && byId('client-edit-text').value !== clientEdit.text
    && !window.confirm('Discard unsaved client text?')) return false;
  closeClientEdit();
  return true;
}

function resetClientData() {
  clientData = undefined;
  clientDataOffset = 0;
  clientDataLoad += 1;
  byId('client-import-file').value = '';
  byId('client-rows').replaceChildren();
  closeClientEdit();
}

async function browseClientData() {
  const section = byId('client-section').value;
  const generation = ++clientDataLoad;
  const params = new URLSearchParams({ query: byId('client-query').value, offset: clientDataOffset });
  const [overview, page] = await Promise.all([
    api('/client-data'),
    api(`/client-data/${section}?${params}`),
  ]);
  if (generation !== clientDataLoad || selectedView !== 'client-data' || !token) return;
  clientData = overview;
  const source = overview.managed ? 'Server-managed' : overview.bootstrap || overview.seed ? 'Loaded from existing files' : 'Server defaults';
  byId('client-data-summary').textContent = `${source} - Setup data ${overview.bootstrap ? 'loaded' : 'empty'} - Gameplay seed ${overview.seed ? 'loaded' : 'empty'}`;
  byId('client-export-bootstrap').disabled = !overview.bootstrap;
  byId('client-export-seed').disabled = !overview.seed;
  byId('client-rows-summary').textContent = page.total ? `${page.total.toLocaleString()} matching records` : 'No matching records.';
  byId('client-prev').disabled = !clientDataOffset;
  byId('client-next').disabled = clientDataOffset + limit >= page.total;
  const rows = page.rows.map(({ reference, text, index }) => {
    const row = element('tr');
    row.append(element('td', reference || '-'), element('td', text || '-'), element('td'));
    row.lastChild.append(button('Edit', () => {
      if (!discardClientEdit()) return;
      clientEdit = { section, revision: page.revision, index, text };
      byId('client-edit-heading').textContent = byId('client-section').selectedOptions[0].textContent;
      byId('client-edit-text').value = text;
      byId('client-edit-text').maxLength = section.endsWith('_name') ? 50 : 1000;
      byId('client-edit').hidden = false;
      byId('client-edit-text').focus();
    }));
    return row;
  });
  byId('client-rows').replaceChildren(...rows);
}

bind('client-import', 'submit', async () => {
  const kind = byId('client-import-kind').value;
  const file = byId('client-import-file').files[0];
  if (!file || !clientData || !discardClientEdit()) return;
  if (clientData[kind] && !window.confirm('Replace the currently loaded data for this file?')) return;
  await api(`/client-data/import/${kind}`, {
    method: 'PUT',
    body: file,
    headers: { 'Content-Type': 'application/json', 'If-Match': `"${clientData.revision}"` },
  });
  byId('client-import-file').value = '';
  byId('client-section').value = kind === 'bootstrap' ? 'setup_banners' : 'gifts';
  byId('client-query').value = '';
  clientDataOffset = 0;
  await browseClientData();
  status('Client data imported and active.');
});

for (const kind of ['bootstrap', 'seed']) {
  bind(`client-export-${kind}`, 'click', async () => {
    const text = await api(`/client-data/export/${kind}`, { raw: true });
    saveDownload(new Blob([text], { type: 'application/json' }), `en-${kind}.json`);
  });
}

bind('client-search', 'submit', async () => {
  if (!discardClientEdit()) return;
  clientDataOffset = 0;
  await browseClientData();
});
bind('client-section', 'change', async () => {
  if (!discardClientEdit()) {
    byId('client-section').value = clientEdit.section;
    return;
  }
  clientDataOffset = 0;
  await browseClientData();
});
bind('client-prev', 'click', async () => {
  if (!discardClientEdit()) return;
  clientDataOffset = Math.max(0, clientDataOffset - limit);
  await browseClientData();
});
bind('client-next', 'click', async () => {
  if (!discardClientEdit()) return;
  clientDataOffset += limit;
  await browseClientData();
});
bind('client-edit', 'submit', async () => {
  if (!clientEdit) return;
  const { section, revision, index } = clientEdit;
  await api(`/client-data/${section}`, json('PATCH', { revision, index, text: byId('client-edit-text').value }));
  closeClientEdit();
  await browseClientData();
  status('Client text saved and active.');
});
byId('client-edit-close').addEventListener('click', discardClientEdit);

let publicContentRevision;
let socialFields = [];
const recommendedStories = ['recommend-unit', 'recommend-featured', 'recommend-alternate'].map(byId);
function updateStoryControls() {
  const enabled = byId('custom-story-recommendations').checked;
  for (const input of recommendedStories) input.disabled = !enabled;
}
byId('custom-story-recommendations').addEventListener('change', updateStoryControls);

async function browsePublicContent() {
  byId('public-content-form').hidden = true;
  const data = await api('/public-content');
  publicContentRevision = data.revision;
  socialFields = data.links.map(link => {
    const row = element('tr');
    const label = element('th', link.name);
    label.scope = 'row';
    const mode = element('select');
    for (const [value, label] of [['default', 'Default'], ['custom', 'Custom'], ['hidden', 'Hidden']]) {
      const option = element('option', label);
      option.value = value;
      mode.append(option);
    }
    mode.setAttribute('aria-label', `Setting for ${link.name}`);
    mode.value = !link.override ? 'default' : link.override.enabled ? 'custom' : 'hidden';
    const title = element('input');
    title.maxLength = 256;
    title.required = true;
    title.setAttribute('aria-label', `Title for ${link.name}`);
    title.value = link.override?.title ?? link.default_title;
    const url = element('input');
    url.type = 'url';
    url.required = true;
    url.setAttribute('aria-label', `Destination for ${link.name}`);
    url.value = link.override?.url ?? link.default_url;
    const update = () => { title.disabled = url.disabled = mode.value !== 'custom'; };
    mode.addEventListener('change', update);
    update();
    row.append(label);
    for (const control of [mode, title, url]) {
      const cell = element('td');
      cell.append(control);
      row.append(cell);
    }
    return { id: link.id, row, mode, title, url };
  });
  byId('social-link-rows').replaceChildren(...socialFields.map(field => field.row));
  byId('public-information-count').textContent = data.imported_information_count
    ? `${data.imported_information_count} notices loaded from proxy cap`
    : 'Public notices using seed file';
  byId('custom-story-recommendations').checked = data.story_recommendations !== null;
  (data.story_recommendations ?? [10, 185, 58]).forEach((value, index) => { recommendedStories[index].value = value; });
  updateStoryControls();
  byId('multi-live-maintenance').checked = data.multi_live_maintenance;
  byId('diarkis-status').textContent = data.issuer_configured
    ? 'diarkis server ticket config valid'
    : 'diarkis server ticket config invalid, coop in maintenance';
  byId('public-content-form').hidden = false;
}

bind('public-content-form', 'submit', async () => {
  const links = {};
  for (const { id, mode, title, url } of socialFields) {
    if (mode.value !== 'default') {
      links[id] = { title: title.value, url: url.value, enabled: mode.value === 'custom' };
    }
  }
  await api('/public-content', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      revision: publicContentRevision,
      links,
      multi_live_maintenance: byId('multi-live-maintenance').checked,
      story_recommendations: byId('custom-story-recommendations').checked
        ? recommendedStories.map(input => input.valueAsNumber)
        : null,
    }),
  });
  await browsePublicContent();
  status('Public content saved.');
});

let dashboardRequest = 0;
let dashboardLastSample;
const dashboardDate = new Intl.DateTimeFormat(undefined, {dateStyle:'short', timeStyle:'short'});
const dashboardNumber = new Intl.NumberFormat();
const dashboardImageCache = new Map();

function populateDashboardArtwork(img, path) {
  let pending = dashboardImageCache.get(path);
  if (!pending) {
    pending = api(path.replace('/admin/api', ''), { blob: true }).then(blob => URL.createObjectURL(blob));
    dashboardImageCache.set(path, pending);
    pending.catch(() => dashboardImageCache.delete(path));
    if (dashboardImageCache.size > 100) {
      const first = dashboardImageCache.keys().next().value;
      dashboardImageCache.get(first).then(URL.revokeObjectURL).catch(() => {});
      dashboardImageCache.delete(first);
    }
  }
  pending.then(url => { if (img.isConnected) { img.src = url; img.hidden = false; } }).catch(() => {});
}

function dashboardMeasure(value) {
  if (value == null) return 'Unavailable';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit++; }
  return new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 }).format(value) + ' ' + units[unit];
}

function dashboardDeck(deck) {
  const cards = element('ol');
  cards.className = 'dashboard-deck';
  for (const card of deck.cards) {
    const cardView = element('li');
    const art = element('div');
    const fallback = element('span', card ? 'Card art unavailable' : 'Empty slot???');
    art.append(fallback);
    art.className = 'dashboard-art';
    cardView.append(art);
    if (card) {
      const img = element('img');
      img.alt = '';
      img.hidden = true;
      img.addEventListener('load', () => { fallback.hidden = true; }, { once: true });
      art.append(img);
      const name = element('strong', card.name || `Card #${card.id}`);
      const role = card.leader ? ' (Leader)' : card.sub_leader ? ' (Sub-leader)' : '';
      cardView.append(name, element('small', `Lv. ${card.level}${role}`));
      queueMicrotask(() => populateDashboardArtwork(img, card.thumbnail));
    }
    cards.append(cardView);
  }
  return cards;
}

async function browseDashboard() {
  const generation = ++dashboardRequest;
  const data = await api('/dashboard');
  if (generation !== dashboardRequest || selectedView !== 'dashboard' || !token) return;
  renderOngoingGachas(byId('dashboard-gachas'), data.gachas);
  const { resources } = data;
  const elapsed = dashboardLastSample && (data.sampled_at - dashboardLastSample.sampled_at) / 1000;
  const cpuSeconds = dashboardLastSample && resources.cpu_seconds != null && dashboardLastSample.resources.cpu_seconds != null
    ? resources.cpu_seconds - dashboardLastSample.resources.cpu_seconds : null;
  const cpu = elapsed > 0 && cpuSeconds != null && cpuSeconds >= 0
    ? `${(cpuSeconds / elapsed * 100).toFixed(1)}%` : 'waiting';
  dashboardLastSample = data;
  const uptime = Math.floor(resources.uptime_seconds / 60);
  const metrics = [
    ['Game sessions', dashboardNumber.format(data.active_sessions)],
    ['Player dashboard sessions', dashboardNumber.format(data.player_dashboard_sessions)],
    ['Process CPU', cpu],
    ['Peak memory', dashboardMeasure(resources.peak_resident_bytes)],
    ['Data disk available', dashboardMeasure(resources.disk_available_bytes)],
    ['Uptime', uptime < 60 ? `${uptime} min` : `${Math.floor(uptime / 60)} h ${uptime % 60} min`],
  ];
  byId('dashboard-metrics').replaceChildren(...metrics.map(([label, value]) => {
    const metric = element('div');
    metric.append(element('dt', label), element('dd', value));
    return metric;
  }));
  byId('dashboard-updated').textContent = `Updated ${new Date(data.sampled_at).toLocaleTimeString()}`;
  byId('dashboard-active-note').textContent = data.players.length
    ? `${data.players.length} of ${data.active_sessions} sessions active in the last ${data.active_window_minutes} min`
    : `no status for ${data.active_window_minutes} min`;
  byId('dashboard-players').replaceChildren(...data.players.map(player => {
    const entry = element('article');
    entry.className = 'dashboard-player';
    const header = element('h3', player.name || 'Player');
    const activity = player.playing ? ` - Playing ${player.playing}` : '';
    const info = element('p', `Rank ${player.rank} - ${player.platform || 'Unknown platform'} - last act ${dashboardDate.format(player.last_active_at)}${activity}`);
    info.className = 'subtle';
    const deck = element('p', player.deck.name || `Main deck - slot ${player.deck.slot}`);
    entry.append(header, info, deck, dashboardDeck(player.deck));
    return entry;
  }));
  byId('dashboard-shows').replaceChildren(...data.recent_shows.map(show => {
    const row = element('tr');
    const description = show.mode === 'challenge' ? ' - Challenge' : show.auto ? ' - Auto' : '';
    const rank = show.cleared ? show.score_rank.replace('rank_', '').toUpperCase() : 'Failed';
    for (const value of [show.player_name || 'Player', show.title + description, show.difficulty,
      dashboardNumber.format(show.score), rank, dashboardDate.format(show.completed_at)]) row.append(element('td', value));
    return row;
  }));
  byId('dashboard-show-table').hidden = !data.recent_shows.length;
  byId('dashboard-no-shows').hidden = !!data.recent_shows.length;
}

bind('dashboard-refresh', 'click', browseDashboard);
setInterval(() => {
  if (token && selectedView === 'dashboard' && !document.hidden) {
    browseDashboard().catch(error => {
      if (token && selectedView === 'dashboard') byId('dashboard-updated').textContent = error.message;
    });
  }
}, 15000);
