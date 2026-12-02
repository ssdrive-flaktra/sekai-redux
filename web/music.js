'use strict';

const songModes = { image: 'Jacket', original: 'Original MV', mv_2d: '2D MV', mv: '3D MV' };
// WHAT happened on april fools 2022????
const vocalKinds = {
  original_song: 'Original song', virtual_singer: 'Virtual Singer', sekai: 'Sekai',
  another_vocal: 'Cover', instrumental: 'Instrumental', april_fool_2022: 'April Fools 2022',
};
let songList = [];
let songEditor;
let songGeneration = 0;
let musicAssetGeneration = 0;
let songDirty = false;
let songReaders = [];
let musicJson = false;
let tipEditor;
let tipGeneration = 0;
let tipsDirty = false;
let tipReaders = [];

function resetSongEditor() {
  songGeneration++;
  musicAssetGeneration++;
  songEditor = undefined;
  songList = [];
  songDirty = false;
  songReaders = [];
  byId('music-detail').hidden = true;
  byId('music-editor-song').replaceChildren();
}

function resetTips() {
  tipGeneration++;
  tipEditor = undefined;
  tipReaders = [];
  tipsDirty = false;
  byId('tips-form').hidden = true;
  byId('tip-rows').replaceChildren();
}

function discardSongEdit() {
  return !songDirty || window.confirm('Discard unsaved changes?');
}

// idk man
function discardTipEdit() {
  return !tipsDirty || window.confirm('Discard unsaved tip edits?');
}

function option(value, text) {
  const node = element('option', text);
  node.value = value;
  return node;
}

function songOptions(preferred = byId('music-editor-song').value) {
  const q = byId('music-editor-query').value.trim().toLowerCase();
  const matches = songList.filter(song => !q || String(song.id).includes(q.replace(/^#/, '')) || song.title.toLowerCase().includes(q));
  const select = byId('music-editor-song');
  select.replaceChildren(...matches.map(song => option(song.id, `#${song.id} - ${song.title}`)));
  if (matches.some(song => String(song.id) === String(preferred))) select.value = preferred;
  select.disabled = matches.length === 0;
  byId('music-select-form').querySelector('button').disabled = select.disabled;
}

async function browseSongs() {
  const generation = ++songGeneration;
  musicAssetGeneration++;
  const items = await api('/music');
  if (generation !== songGeneration || selectedView !== 'music-editor' || !token) return;
  songList = items.sort((a, b) => a.title.localeCompare(b.title) || a.id - b.id);
  byId('music-empty').hidden = songList.length !== 0;
  songOptions(songEditor?.song.id);
  if (songEditor) await openSong(songEditor.song.id, songEditor.section);
}

bind('music-select-form', 'submit', async () => {
  if (!discardSongEdit()) return;
  await openSong(Number(byId('music-editor-song').value));
});
byId('music-editor-query').addEventListener('input', () => songOptions());

const musicUrl = (id, target) => `/music/${id}?platform=${target}`;
const currentSection = () => songEditor.sections.find(section => section.table === songEditor.section);
const currentVocals = () => songEditor.sections.find(section => section.table === 'musicVocals')?.rows || [];

async function openSong(id, section) {
  const generation = ++songGeneration;
  musicAssetGeneration++;
  const target = byId('music-platform').value;
  const previousSlot = songEditor?.song.id === id ? byId('music-slot').value : '';
  const data = await api(musicUrl(id, target));
  if (generation !== songGeneration || !token || selectedView !== 'music-editor') return;
  songEditor = { ...data, section: section || 'musics' };
  if (!currentSection()) songEditor.section = 'musics';
  const item = songList.find(item => item.id === id);
  if (item) Object.assign(item, { title: data.song.title, categories: data.song.categories });
  songOptions(id);
  byId('music-title').textContent = `#${id} - ${data.song.title}`;
  byId('music-modes').textContent = data.song.categories.map(mode => songModes[mode] || mode).join(' - ');
  byId('music-section').replaceChildren(...data.sections.map(item => option(item.table, item.label)));
  byId('music-section').value = songEditor.section;
  byId('music-detail').hidden = false;
  showSongSection();
  showSongSlots(previousSlot);
}

function labelled(parent, name, control) {
  const label = element('label', name);
  control.setAttribute('aria-label', name);
  label.append(control);
  parent.append(label);
  return label;
}

function enumInput(choices, value) {
  const select = element('select');
  for (const [key, text] of Object.entries(choices)) select.append(option(key, text));
  if (!Object.hasOwn(choices, value)) select.append(option(value, value || 'Choose...'));
  select.value = value;
  return select;
}

function editValue(parent, table, field, value) {
  const label = displayField(table, field);
  if (field === 'categories') {
    const modes = element('fieldset');
    modes.append(element('legend', 'Game modes'));
    const selected = new Set(value);
    const controls = Object.entries(songModes).map(([key, name]) => {
      const checkbox = element('input');
      checkbox.type = 'checkbox';
      checkbox.checked = selected.has(key);
      labelled(modes, name, checkbox).className = 'check';
      return [key, checkbox];
    });
    parent.append(modes);
    return () => {
      const keep = value.filter(key => !Object.hasOwn(songModes, key) || controls.find(([mode]) => mode === key)[1].checked);
      return [...keep, ...controls.filter(([key, control]) => control.checked && !selected.has(key)).map(([key]) => key)];
    };
  }
  if (field === 'musicVocalType') {
    const select = enumInput(vocalKinds, value);
    labelled(parent, label, select);
    return () => select.value;
  }
  if (field === 'musicVocalId') {
    const vocals = Object.fromEntries(currentVocals().map(row => [row.id, `#${row.id} - ${row.caption} - ${row.assetbundleName}`]));
    const select = enumInput(vocals, String(value));
    labelled(parent, 'Vocal version', select);
    return () => Number(select.value);
  }
  const complex = value === null || typeof value === 'object';
  const control = element(complex ? 'textarea' : 'input');
  if (complex) {
    control.rows = 3;
    control.spellcheck = false;
    control.value = JSON.stringify(value, null, 2);
  } else if (typeof value === 'boolean') {
    control.type = 'checkbox';
    control.checked = value;
  } else {
    if (typeof value === 'number') {
      control.type = 'number';
      control.step = 'any';
      control.required = true;
    } else if (field === 'videoLink') {
      control.type = 'url';
      control.required = true;
    }
    control.value = value;
  }
  const wrapper = labelled(parent, label, control);
  if (typeof value === 'boolean') wrapper.className = 'check';
  return () => {
    if (complex) {
      try { return JSON.parse(control.value); } catch { throw new Error(`Enter valid JSON for ${label}.`); }
    }
    if (typeof value === 'boolean') return control.checked;
    if (typeof value === 'number') return control.valueAsNumber;
    return control.value;
  };
}

function creditControls(parent, credits) {
  const box = element('fieldset');
  box.className = 'music-credits';
  box.append(element('legend', 'Singer credits'));
  const entries = element('div');
  const readers = new Map();
  const singers = songEditor.characters;
  const add = credit => {
    const row = element('div');
    row.className = 'toolbar';
    const select = element('select');
    for (const type of ['game_character', 'outside_character']) {
      const group = element('optgroup');
      group.label = type === 'game_character' ? 'Game characters' : 'Outside characters';
      for (const singer of singers.filter(singer => singer.type === type)) {
        group.append(option(`${singer.type}:${singer.id}`, `${singer.name} - #${singer.id}`));
      }
      select.append(group);
    }
    const value = `${credit.characterType}:${credit.characterId}`;
    if (!singers.some(singer => `${singer.type}:${singer.id}` === value)) {
      select.append(option(value, `${credit.characterType} #${credit.characterId}`));
    }
    select.value = value;
    labelled(row, 'Singer', select);
    const seq = editValue(row, 'musicVocals', 'seq', credit.seq ?? 0);
    row.append(button('Remove credit', () => {
      row.remove();
      readers.delete(row);
      songDirty = true;
    }));
    readers.set(row, () => {
      const [characterType, characterId] = select.value.split(':');
      return { ...credit, characterType, characterId: Number(characterId), seq: seq() };
    });
    entries.append(row);
  };
  credits.forEach(add);
  box.append(entries, button('Add singer', () => {
    const singer = singers[0];
    if (!singer) return status('Please import master data split 01 first', true);
    const next = Math.max(-1, ...Array.from(readers.values(), read => read().seq)) + 1;
    add({ id: 0, characterType: singer.type, characterId: singer.id, seq: next });
    songDirty = true;
  }));
  parent.append(box);
  return () => Array.from(readers.values(), read => read());
}

function sectionRow(table, row, expanded) {
  const box = element('details');
  box.className = 'song-row';
  box.open = expanded;
  const name = row.caption || row.title || row.name || row.assetbundleName || row.musicDifficulty || row.musicTag || row.videoLink || row.defaultMusicType;
  const id = row.id === 0 ? 'New row' : `#${row.id ?? row.eventId}`;
  box.append(element('summary', name ? `${name} - ${id}` : id));
  const grid = element('div');
  grid.className = 'form-grid';
  const fields = [];
  const hidden = ['id', 'musicId', ...(table === 'musicVocals' ? ['characters'] : [])];
  for (const [name, value] of Object.entries(row)) {
    if (!hidden.includes(name)) fields.push([name, editValue(grid, table, name, value)]);
  }
  box.append(grid);
  if (table === 'musicVocals') fields.push(['characters', creditControls(box, row.characters || [])]);
  const read = () => ({ ...row, ...Object.fromEntries(fields.map(([name, value]) => [name, value()])) });
  songReaders.push(read);
  if (!['musics', 'musicArtists'].includes(table)) {
    const actions = element('div');
    actions.className = 'actions';
    actions.append(button('Remove row', () => {
      songReaders = songReaders.filter(reader => reader !== read);
      box.remove();
      songDirty = true;
    }));
    box.append(actions);
  }
  byId('music-records').append(box);
}

function showSongSection(rows = currentSection().rows) {
  musicJson = false;
  songDirty = false;
  songReaders = [];
  const records = byId('music-records');
  records.replaceChildren();
  records.hidden = false;
  records.disabled = false;
  byId('music-json-label').hidden = true;
  byId('music-json-toggle').textContent = 'Advanced JSON';
  byId('music-add-row').hidden = ['musics', 'musicArtists'].includes(songEditor.section);
  if (!rows.length) {
    const empty = element('p', 'No rows for this song.');
    empty.className = 'subtle';
    empty.id = 'music-section-empty';
    records.append(empty);
  }
  rows.forEach((row, index) => sectionRow(songEditor.section, row, index === 0));
}

function addMusicRow() {
  const nextSeq = Math.max(0, ...songReaders.map(read => read().seq || 0)) + 1;
  const vocal = currentVocals()[0]?.id || 0;
  const next = {
    musicVocals: { musicVocalType: 'another_vocal', caption: 'Cover ver.', assetbundleName: '', seq: nextSeq, archivePublishedAt: Date.now(),
      releaseConditionId: currentVocals()[0]?.releaseConditionId || 5, characters: [] },
    musicOriginals: { videoLink: '' },
    musicAssetVariants: { musicVocalId: vocal, seq: nextSeq, musicAssetType: 'mv', assetbundleName: '' },
    musicVideoCharacters: { defaultMusicType: 'sekai', gameCharacterUnitId: 1, dancePriority: nextSeq, seq: nextSeq, priority: nextSeq },
    musicDanceMembers: { defaultMusicType: 'sekai', characterId1: 1, unit1: 'light_sound' },
    episodeMusicVideoCostumes: { musicVocalId: vocal, character3dId1: 1 },
    musicDifficulties: { musicDifficulty: 'master', playLevel: 1, totalNoteCount: 1 },
    musicTags: { musicTag: '', seq: nextSeq },
    limitedTimeMusics: { startAt: Date.now(), endAt: Date.now() + 86400000 },
    eventMusics: { eventId: 1, seq: nextSeq, releaseConditionId: 5 },
  }[songEditor.section];
  if (!next) return;
  byId('music-section-empty')?.remove();
  sectionRow(songEditor.section, songEditor.section === 'eventMusics' ? next : { id: 0, ...next }, true);
  songDirty = true;
}

function musicRows() {
  const rows = musicJson ? JSON.parse(byId('music-json').value) : songReaders.map(read => read());
  if (!Array.isArray(rows) || rows.some(row => !row || Array.isArray(row) || typeof row !== 'object')) {
    throw new Error('Enter an array of record objects.');
  }
  return rows;
}

bind('music-section', 'change', async () => {
  if (!discardSongEdit()) {
    byId('music-section').value = songEditor.section;
    return;
  }
  songEditor.section = byId('music-section').value;
  showSongSection();
});
for (const id of ['music-records', 'music-json']) byId(id).addEventListener('input', () => { songDirty = true; });
bind('music-add-row', 'click', addMusicRow);
bind('music-json-toggle', 'click', async () => {
  const rows = musicRows();
  if (musicJson) {
    const dirty = songDirty;
    showSongSection(rows);
    songDirty = dirty;
  } else {
    musicJson = true;
    byId('music-json').value = JSON.stringify(rows, null, 2);
    byId('music-json-label').hidden = false;
    byId('music-records').hidden = true;
    byId('music-records').disabled = true;
    byId('music-add-row').hidden = true;
    byId('music-json-toggle').textContent = 'Field editor';
  }
});
bind('music-record-form', 'submit', async () => {
  const id = songEditor.song.id;
  const editor = songEditor;
  const { revision, table } = currentSection();
  const rows = musicRows();
  const controls = ['music-records', 'music-json', 'music-section', 'music-add-row', 'music-json-toggle'].map(byId);
  controls.forEach(control => { control.disabled = true; });
  try {
    await api(`/music/${id}/${table}`, json('PUT', { revision, rows }));
    if (selectedView !== 'music-editor' || songEditor !== editor) return;
    await openSong(id, table);
    status('Music section saved.');
  } finally {
    controls.forEach(control => { control.disabled = false; });
    byId('music-records').disabled = musicJson;
  }
});

const songSlot = () => songEditor?.slots.find(slot => slot.path === byId('music-slot').value);
const bundleObjectPath = (target, path) => `/assets/${target}/object/${path.split('/').map(encodeURIComponent).join('/')}`;
const bundleFileName = path => path.split('/').at(-1);

function showSongSlots(preferred) {
  const select = byId('music-slot');
  const sections = new Map();
  for (const slot of songEditor.slots) {
    if (!sections.has(slot.group)) {
      const group = element('optgroup');
      group.label = slot.group;
      sections.set(slot.group, group);
    }
    sections.get(slot.group).append(option(slot.path, `${slot.label} - ${slot.path}`));
  }
  select.replaceChildren(...sections.values());
  if (songEditor.slots.some(slot => slot.path === preferred)) select.value = preferred;
  const slot = songSlot();
  byId('music-slot-state').textContent = !songEditor.indexed
    ? 'No asset index found for this platform (or generic error)'
    : [
        slot?.cached ? 'Cached bundle' : slot?.entry ? 'Indexed bundle' : 'Target missing from index',
        slot?.template ? `Template: ${slot.template.bundleName}` : 'No indexed template for this slot',
      ].join(' - ');
  byId('music-upload').hidden = !slot || !songEditor.indexed;
  byId('music-template-bundle').disabled = !slot?.template;
  byId('music-template-entry').disabled = !slot?.template;
}

async function reloadSongAssets() {
  if (!songEditor) return;
  const generation = ++musicAssetGeneration;
  const id = songEditor.song.id;
  const target = byId('music-platform').value;
  byId('music-upload').hidden = true;
  byId('music-template-bundle').disabled = true;
  byId('music-template-entry').disabled = true;
  byId('music-slot-state').textContent = 'Loading platform bundles...';
  const data = await api(musicUrl(id, target));
  if (generation !== musicAssetGeneration || songEditor?.song.id !== id || selectedView !== 'music-editor' || !token) return;
  songEditor.slots = data.slots;
  songEditor.indexed = data.indexed;
  showSongSlots(byId('music-slot').value);
}

bind('music-platform', 'change', async () => {
  session('sekai-redux-music-platform', byId('music-platform').value);
  byId('music-upload').reset();
  await reloadSongAssets();
});
byId('music-platform').value = session('sekai-redux-music-platform') === 'android' ? 'android' : 'ios';
byId('music-slot').addEventListener('change', () => {
  byId('music-upload').reset();
  showSongSlots(byId('music-slot').value);
});
bind('music-template-entry', 'click', async () => {
  const entry = songSlot()?.template;
  if (!entry) return;
  saveDownload(new Blob([JSON.stringify(entry, null, 2)], { type: 'application/json' }), `${bundleFileName(entry.bundleName)}.json`);
});
bind('music-template-bundle', 'click', async () => {
  const slot = songSlot();
  const entry = slot?.template;
  if (!entry) return;
  const target = byId('music-platform').value;
  status(`Preparing ${entry.bundleName}...`);
  if (!(slot.cached && entry.bundleName === slot.path)) {
    const { results } = await api(`/assets/${target}/fetch`, json('POST', { names: [entry.bundleName] }));
    if (results[0]?.status === 'failed') throw new Error(results[0].error);
  }
  const blob = await api(bundleObjectPath(target, entry.bundleName), { blob: true });
  saveDownload(blob, `${bundleFileName(entry.bundleName)}.bundle`);
  await reloadSongAssets();
  status(`Downloaded ${entry.bundleName}. Download the metadata to use it in the desktop editor.`);
});
bind('music-upload', 'submit', async () => {
  const slot = songSlot();
  if (!slot) return;
  const target = byId('music-platform').value;
  const file = byId('music-bundle-file').files[0];
  const selectedEntry = byId('music-entry-file').files[0];
  const entry = JSON.parse(await selectedEntry.text());
  if (!entry || !Object.hasOwn(entry, 'bundleName')) throw new Error('Choose metadata saved by the bundle editor.');
  if (entry.bundleName !== slot.path) throw new Error(`Repack the bundle using target path ${slot.path} before uploading.`);
  status(`Uploading ${slot.path} for ${target}...`);
  await uploadBundle(target, entry, file);
  await refreshOverview();
  if (selectedView === 'music-editor' && byId('music-platform').value === target) {
    byId('music-upload').reset();
    await reloadSongAssets();
  }
  status(`Uploaded ${slot.path}.`);
});
bind('music-publish-data', 'click', () => {
  if (songDirty) throw new Error('Save this music section before publishing.');
  return publishVersion('data');
});
bind('music-publish-assets', 'click', () => publishVersion('asset'));

function addTip(tip) {
  const row = element('div');
  row.className = 'tip-row';
  const title = element('input');
  title.required = true;
  title.maxLength = 120;
  title.value = tip.title;
  const description = element('textarea');
  description.required = true;
  description.maxLength = 1500;
  description.rows = 3;
  description.value = tip.description;
  labelled(row, 'Title', title);
  labelled(row, 'Tip text', description);
  const ranks = element('div');
  ranks.className = 'toolbar';
  const inputRank = (label, value) => {
    const input = element('input');
    input.type = 'number';
    input.min = 1;
    input.max = 999;
    input.required = true;
    input.value = value;
    labelled(ranks, label, input);
    return input;
  };
  const from = inputRank('Minimum player rank', tip.fromUserRank);
  const to = inputRank('Maximum player rank', tip.toUserRank);
  const read = () => ({ title: title.value, description: description.value, fromUserRank: from.valueAsNumber, toUserRank: to.valueAsNumber });
  ranks.append(button('Remove tip', () => {
    row.remove();
    tipReaders = tipReaders.filter(reader => reader !== read);
    tipsDirty = true;
  }));
  row.append(ranks);
  byId('tip-rows').append(row);
  tipReaders.push(read);
  return title;
}

async function browseTips() {
  const generation = ++tipGeneration;
  const data = await api('/tips');
  if (generation !== tipGeneration || selectedView !== 'tips' || !token) return;
  showTips(data);
}

function showTips(data) {
  tipEditor = data;
  tipReaders = [];
  tipsDirty = false;
  byId('tip-rows').replaceChildren();
  byId('tips-mode').value = data.settings.enabled ? 'custom' : 'default';
  data.settings.custom.forEach(addTip);
  byId('tips-form').hidden = false;
}

byId('tips-form').addEventListener('input', () => { tipsDirty = true; });
bind('tip-add', 'click', async () => {
  addTip({ title: '', description: '', fromUserRank: 1, toUserRank: 999 }).focus();
  tipsDirty = true;
});
bind('tips-form', 'submit', async () => {
  const settings = { enabled: byId('tips-mode').value === 'custom', custom: tipReaders.map(read => read()) };
  const data = await api('/tips', json('PUT', { revision: tipEditor.revision, settings }));
  if (selectedView === 'tips' && token) showTips(data);
  status('Loading tips saved.');
});
bind('tips-publish', 'click', () => {
  if (tipsDirty) throw new Error('Save the loading tips before publishing.');
  return publishVersion('data');
});

token = session(adminSessionKey) || '';
if (token) document.addEventListener('DOMContentLoaded', () => openAdmin().catch(error => status(error.message, true)), {once:true});
