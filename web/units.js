'use strict';

const unitProfileFields = {
  unitName: 'Display name',
  unitProfileName: 'Profile name',
  profileSentence: 'Profile description',
  colorCode: 'Unit color',
  seq: 'Display order',
};
const unitPaletteFields = {
  colorCode: 'Character color',
  skinColorCode: 'Skin color',
  skinShadowColorCode1: 'Skin shadow color 1',
  skinShadowColorCode2: 'Skin shadow color 2',
};
let unitCatalog;
let unitEditor;
let unitAssets;
let unitGeneration = 0;
let unitAssetGeneration = 0;

const selectedUnit = () => unitCatalog?.units.find(unit => unit.profile.unit === byId('unit-select').value);
const selectedUnitAsset = () => unitAssets?.slots.find(slot => slot.path === byId('unit-asset-select').value);
const unitPlatform = () => byId('unit-platform').value;

function resetUnits() {
  unitGeneration += 1;
  unitAssetGeneration += 1;
  unitCatalog = unitEditor = unitAssets = undefined;
  byId('unit-detail').hidden = true;
}

function unitChanges() {
  if (!unitEditor) return {};
  return Object.fromEntries(Object.entries(unitEditor.inputs)
    .map(([field, input]) => [field, input.type === 'number' ? input.valueAsNumber : input.value])
    .filter(([field, value]) => value !== unitEditor.original[field]));
}

function discardUnitEdit() {
  return !Object.keys(unitChanges()).length || window.confirm('Discard the unsaved unit changes?');
}

async function browseUnits() {
  const generation = ++unitGeneration;
  const catalog = await api('/units');
  if (generation !== unitGeneration || selectedView !== 'units' || !token) return;
  const priorUnit = byId('unit-select').value;
  const priorRecord = byId('unit-record-select').value;
  unitCatalog = catalog;
  byId('unit-empty').hidden = catalog.units.length > 0;
  byId('unit-detail').hidden = !catalog.units.length;
  if (!catalog.units.length) return;
  byId('unit-select').replaceChildren(...catalog.units.map(({ profile }) =>
    option(profile.unit, profile.unitName || profile.unit)));
  if (catalog.units.some(unit => unit.profile.unit === priorUnit)) byId('unit-select').value = priorUnit;
  showUnitRecords(priorRecord);
  await browseUnitAssets();
}

function showUnitRecords(previous) {
  const select = byId('unit-record-select');
  const unit = selectedUnit();
  select.replaceChildren(option('profile', 'Unit profile'), ...unit.members.map(member =>
    option(String(member.id), `${member.name}${member.primary ? '' : ' - support variant'}`)));
  if ([...select.options].some(item => item.value === previous)) select.value = previous;
  showUnitRecord();
}

function showUnitRecord() {
  const unit = selectedUnit();
  const selected = byId('unit-record-select').value;
  const profile = selected === 'profile';
  const member = unit.members.find(item => String(item.id) === selected);
  const fields = byId('unit-fields');
  fields.replaceChildren();
  unitEditor = undefined;
  byId('unit-record-form').hidden = !profile && !member?.value;
  const asset = unit.asset_id == null ? '' : ` - Asset ID ${unit.asset_id}`;
  byId('unit-record-note').textContent = profile
    ? `Unit key ${unit.profile.unit}${asset}`
    : member?.value ? `Character #${member.id} - ${member.primary ? 'Primary unit' : 'Support variant'}`
      : 'Add a palette record for this character in Master data -> gameCharacterUnits';
  if (!profile && !member?.value) return;
  const original = profile ? unit.profile : member.value;
  const inputs = {};
  for (const [field, label] of Object.entries(profile ? unitProfileFields : unitPaletteFields)) {
    const control = element(field === 'profileSentence' ? 'textarea' : 'input');
    if (field === 'profileSentence') control.rows = 4;
    if (field === 'seq') {
      control.type = 'number';
      control.min = 0;
      control.max = 2147483647;
      control.step = 1;
    }
    if (field.toLowerCase().includes('colorcode')) {
      control.pattern = '#[a-fA-F0-9]{6}';
      control.title = 'Use a hex color such as #4455dd';
      control.spellcheck = false;
    }
    control.required = field !== 'profileSentence';
    control.value = original[field] ?? '';
    labelled(fields, label, control);
    inputs[field] = control;
  }
  unitEditor = {
    unit: unit.profile.unit, selected, original, inputs,
    row: profile ? unit.row : member.row,
    table: profile ? unitCatalog.profile_table : unitCatalog.member_table,
  };
}

async function browseUnitAssets() {
  const generation = ++unitAssetGeneration;
  const key = selectedUnit().profile.unit;
  const platform = unitPlatform();
  const select = byId('unit-asset-select');
  const previous = select.value;
  unitAssets = undefined;
  select.replaceChildren();
  showUnitAsset('Loading asset slots...');
  const result = await api(`/units/${encodeURIComponent(key)}/assets?platform=${platform}`);
  if (generation !== unitAssetGeneration || selectedView !== 'units' || !token) return;
  unitAssets = result;
  select.replaceChildren(...result.slots.map(slot => option(slot.path, slot.label)));
  if (result.slots.some(slot => slot.path === previous)) select.value = previous;
  showUnitAsset();
}

function showUnitAsset(message) {
  const slot = selectedUnitAsset();
  byId('unit-upload').reset();
  byId('unit-download-bundle').disabled = !slot?.entry;
  byId('unit-download-entry').disabled = !slot?.entry;
  byId('unit-upload').hidden = !slot || !unitAssets?.indexed;
  byId('unit-asset-note').textContent = message || (slot
    ? `${slot.path} - ${slot.cached ? 'Cached' : slot.entry ? 'Indexed' : 'Missing from index'}. ${slot.note}${unitAssets.indexed ? '' : ' Import the platform\'s index to manage bundles.'}`
    : 'No downloadable artwork slots for this unit.');
}

bind('unit-select', 'change', async () => {
  if (!discardUnitEdit()) {
    byId('unit-select').value = unitEditor.unit;
    return;
  }
  showUnitRecords('profile');
  await browseUnitAssets();
});
bind('unit-record-select', 'change', () => {
  if (!discardUnitEdit()) {
    byId('unit-record-select').value = unitEditor.selected;
    return;
  }
  showUnitRecord();
});
bind('unit-record-form', 'submit', async () => {
  const form = unitEditor;
  const fields = unitChanges();
  if (!form || !Object.keys(fields).length) return;
  await api(tablePath(form.table), json('PATCH', {
    revision: form.table.revision, row: form.row, fields,
  }));
  if (unitEditor === form && selectedView === 'units') await browseUnits();
  status('Saved unit changes.');
});
bind('unit-publish-data', 'click', () => {
  if (Object.keys(unitChanges()).length) throw new Error('Save your unit changes before publishing.');
  return publishVersion('data');
});
bind('unit-platform', 'change', browseUnitAssets);
bind('unit-asset-select', 'change', () => showUnitAsset());
bind('unit-download-entry', 'click', () => {
  const slot = selectedUnitAsset();
  if (slot?.entry) {
    const file = new Blob([JSON.stringify(slot.entry, null, 2)], {type:'application/json'});
    saveDownload(file, `${slot.path.replaceAll('/', '_')}.json`);
  }
});
bind('unit-download-bundle', 'click', async () => {
  const slot = selectedUnitAsset();
  if (!slot?.entry) return;
  const platform = unitPlatform();
  if (!slot.cached) {
    const { results } = await api(`/assets/${platform}/fetch`, json('POST', {names:[slot.path]}));
    if (results[0]?.status === 'failed') throw new Error(results[0].error);
  }
  const blob = await api(bundleObjectPath(platform, slot.path), {blob:true});
  saveDownload(blob, `${slot.path.replaceAll('/', '_')}.bundle`);
  if (selectedUnitAsset() === slot) {
    slot.cached = true;
    showUnitAsset();
  }
  status(`Downloaded ${slot.path}.`);
});
bind('unit-upload', 'submit', async () => {
  const slot = selectedUnitAsset();
  if (!slot) return;
  const platform = unitPlatform();
  const file = byId('unit-bundle-file').files[0];
  const entry = JSON.parse(await byId('unit-entry-file').files[0].text());
  if (entry?.bundleName !== slot.path) throw new Error(`Choose a repacked bundle for ${slot.path}.`);
  await uploadBundle(platform, entry, file);
  if (selectedView === 'units' && platform === unitPlatform()) await browseUnitAssets();
  status(`Uploaded ${slot.path}.`);
});
bind('unit-publish-assets', 'click', () => publishVersion('asset'));
