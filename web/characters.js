'use strict';

const characterTableLabels = {
  gameCharacters: 'Character identity',
  gameCharacterUnits: 'Unit palettes',
  cards: 'Cards and support units',
  character3ds: '3D costumes',
  characterProfiles: 'Profile',
  characterRanks: 'Rank tiers',
  gameCharacterUnit3dMotions: 'Costume motions',
  liveClearVoices: 'Live result voices',
  characterArchiveVoices: 'Archive voices',
  ingameCutinCharacters: 'Combo cut-ins',
};

let characterReview;
let characterEdit;
let characterGeneration = 0;

function closeCharacterRecord() {
  characterEdit = undefined;
  byId('character-record').hidden = true;
}

function resetCharacters() {
  characterGeneration++;
  characterReview = undefined;
  closeCharacterRecord();
  byId('character-detail').hidden = true;
}

function characterRecordDirty() {
  if (!characterEdit) return false;
  return characterEdit.raw
    ? byId('character-json').value !== characterEdit.original
    : characterEdit.fields.some(field => field.read() !== field.initial);
}

function discardCharacterEdit() {
  return !characterRecordDirty() || window.confirm('Discard unsaved changes?');
}

async function browseCharacters() {
  const generation = ++characterGeneration;
  const previous = byId('character-select').value;
  const result = await api('/characters');
  if (generation !== characterGeneration || selectedView !== 'characters' || !token) return;
  const { characters } = result;
  byId('character-empty').hidden = characters.length > 0;
  byId('character-detail').hidden = !characters.length;
  if (!characters.length) return;
  const list = byId('character-select');
  list.replaceChildren(...characters.map(character => {
    const issues = character.issues ? ` - ${character.issues} findings` : '';
    return option(character.id, `#${character.id} ${character.name}${issues}`);
  }));
  if ([...list.options].some(entry => entry.value === previous)) {
    list.value = previous;
  } else {
    const suggested = characters.find(character => character.id > 26 && character.issues)
      || characters.find(character => character.id > 26) || characters[0];
    list.value = suggested.id;
  }
  await loadCharacterReview();
}

async function loadCharacterReview() {
  const id = byId('character-select').value;
  const platform = byId('character-platform').value;
  const generation = ++characterGeneration;
  const previousTable = byId('character-table').value;
  characterReview = undefined;
  byId('character-open-row').disabled = true;
  byId('character-summary').textContent = 'Checking character...';
  byId('character-plan').hidden = true;
  byId('character-findings-wrap').hidden = true;
  closeCharacterRecord();
  const review = await api(`/characters/${id}?platform=${platform}`);
  if (generation !== characterGeneration || selectedView !== 'characters' || !token) return;
  characterReview = { ...review, platform };
  const findings = review.findings;
  byId('character-summary').textContent = findings.length
    ? `${findings.length} ${findings.length === 1 ? 'finding' : 'findings'} for ${review.name || `character #${id}`}.`
    : 'passed';
  if (!review.indexed) {
    byId('character-summary').textContent += ' please import a platform asset index';
  }
  byId('character-findings-wrap').hidden = !findings.length;
  byId('character-findings').replaceChildren(...findings.map(finding => {
    const row = element('tr');
    for (const text of [finding.check, finding.detail, finding.repairable ? 'Placeholder available' : 'Review records']) {
      row.append(element('td', text));
    }
    return row;
  }));
  const repairs = Object.entries(review.repairs);
  const plan = byId('character-plan');
  plan.hidden = !repairs.length;
  plan.open = !!repairs.length;
  byId('character-repair-counts').replaceChildren(...repairs.map(([table, count]) =>
    element('li', `${characterTableLabels[table] || table} - ${count} ${table === 'gameCharacters' ? 'to update' : 'to add'}`)));

  const select = byId('character-table');
  select.replaceChildren(...review.tables.filter(table => table.rows.length).map(table =>
    option(table.table, `${characterTableLabels[table.table] || table.table} (${table.rows.length})`)));
  if ([...select.options].some(entry => entry.value === previousTable)) select.value = previousTable;
  renderCharacterRows();
}

function selectedCharacterTable() {
  return characterReview?.tables.find(table => table.table === byId('character-table').value);
}

function renderCharacterRows() {
  const search = byId('character-search').value.trim().toLowerCase();
  const options = (selectedCharacterTable()?.rows || []).filter(row =>
    `${row.id ?? ''} ${row.label}`.toLowerCase().includes(search));
  const row = byId('character-row');
  row.replaceChildren(...options.map(record =>
    option(record.index, [record.id != null ? `#${record.id}` : '', record.label].filter(Boolean).join(' - ') || `Row ${record.index + 1}`)));
  byId('character-open-row').disabled = !options.length;
}

async function openCharacterRecord() {
  const table = selectedCharacterTable();
  const row = byId('character-row').value;
  if (!table || !row || !discardCharacterEdit()) return;
  const generation = characterGeneration;
  const path = `/master/table/${encodeURIComponent(table.split)}/${encodeURIComponent(table.table)}`;
  const record = await api(`${path}/record/${row}`);
  if (generation !== characterGeneration || selectedView !== 'characters' || table !== selectedCharacterTable()
      || row !== byId('character-row').value) return;
  if (record.revision !== table.revision) {
    throw new Error('recheck character pls, table changed');
  }
  byId('character-fields').replaceChildren();
  byId('character-complex').replaceChildren();
  byId('character-structured').open = false;
  byId('character-json').value = record.json;
  const fields = (record.fields || []).map(field =>
    fieldControl(table.table, field, false, 'character-fields', 'character-complex'));
  const selected = table.rows.find(item => item.index === Number(row));
  byId('character-record-title').textContent = `${characterTableLabels[table.table]} - ${selected?.id != null ? `#${selected.id}` : `row ${Number(row) + 1}`}`;
  const voice = table.table === 'characterArchiveVoices';
  characterEdit = { path, row, revision: record.revision, fields, original: record.json, raw: !fields.length, voice };
  byId('character-record-note').hidden = !voice;
  byId('character-record').hidden = false;
  updateCharacterEditorMode();
  byId('character-record-title').focus();
}

function updateCharacterEditorMode() {
  const { raw, fields } = characterEdit;
  byId('character-fields').hidden = raw;
  byId('character-structured').hidden = raw || !byId('character-complex').childElementCount;
  byId('character-json-label').hidden = !raw;
  byId('character-record-mode').hidden = !fields.length;
  byId('character-record-mode').textContent = raw ? 'Field editor' : 'Advanced JSON';
}

bind('character-recheck', 'click', async () => {
  if (discardCharacterEdit()) await browseCharacters();
});
bind('character-select', 'change', async () => {
  if (discardCharacterEdit()) {
    byId('character-search').value = '';
    await loadCharacterReview();
  } else byId('character-select').value = characterReview.id;
});
bind('character-platform', 'change', async () => {
  if (discardCharacterEdit()) await loadCharacterReview();
  else byId('character-platform').value = characterReview.platform;
});
byId('character-table').addEventListener('change', renderCharacterRows);
byId('character-search').addEventListener('input', renderCharacterRows);
bind('character-open-row', 'click', openCharacterRecord);
bind('character-close-row', 'click', () => {
  if (discardCharacterEdit()) closeCharacterRecord();
});
bind('character-record-mode', 'click', () => {
  if (!characterEdit || characterRecordDirty()) {
    status('Save or close the current record before switching editor modes.', true);
    return;
  }
  characterEdit.raw = !characterEdit.raw;
  updateCharacterEditorMode();
});
bind('character-record', 'submit', async () => {
  if (!characterEdit || !characterRecordDirty()) return;
  const { path, revision, row, raw, fields, voice } = characterEdit;
  let changes;
  if (raw) {
    const value = byId('character-json').value;
    JSON.parse(value);
    changes = `"value":${value}`;
  } else {
    changes = `"fields":{${fieldPatch(fields).join(',')}}`;
  }
  const result = await api(voice ? `/characters/${characterReview.id}/voice` : path, {
    method: raw || voice ? 'PUT' : 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: `{"revision":${JSON.stringify(revision)},"row":${row},${changes}}`,
  });
  closeCharacterRecord();
  await browseCharacters();
  const updated = result.updated_cutins;
  status(updated
    ? `Voice saved and ${updated} cutins updated.`
    : 'Character record saved.');
});
bind('character-repair', 'click', async () => {
  if (!characterReview || !discardCharacterEdit()) return;
  const { id, revision } = characterReview;
  await api(`/characters/${id}/repair`, json('POST', { revision }));
  await browseCharacters();
  status('Placeholders saved');
});
bind('character-publish', 'click', async () => {
  if (discardCharacterEdit()) await publishVersion('data');
});
