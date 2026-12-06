'use strict';

const collectiblePageSize = 40;
let collectibleOffset = 0;
let collectibleBusy = 0;
let collectibleForm;
let collectibleDirty = false;
let collectiblePoolOffset = 0;
let portraitRows = [];
let portraitsBusy = false;
const collectibleRarities = [['rarity_1','1*'],['rarity_2','2*'],['rarity_3','3*'],['rarity_4','4*'],['rarity_birthday','Birthday']];
const collectibleKind = () => byId('collectible-kind').value;
const collectiblePlatform = () => byId('collectible-platform').value;
const collectibleUrl = (kind, id, donor) => `/collectibles/${kind}/${id}?platform=${collectiblePlatform()}${donor ? `&template=${donor}` : ''}`;

function discardCollectibleEdit() {
  return !collectibleDirty || confirm('Discard the unsaved card or gacha changes?');
}

function resetCollectibles() {
  collectibleBusy += 1;
  collectibleForm = null;
  collectibleDirty = false;
  collectibleOffset = 0;
  byId('collectible-detail').hidden = true;
  byId('collectible-gacha-metadata').hidden = true;
  byId('collectible-results').replaceChildren();
  resetPortraits();
}

function collectibleTime(ms) {
  if (ms == null) return '';
  const date = new Date(ms);
  return new Date(ms - date.getTimezoneOffset()*60000).toISOString().slice(0, 19);
}

function collectibleInput(parent, title, type, value, attributes = {}) {
  const input = element(type === 'textarea' ? 'textarea' : type === 'select' ? 'select' : 'input');
  if (type === 'select') {
    for (const choice of attributes.options) {
      const { label, value } = typeof choice === 'string' ? { label:choice, value:choice } : choice;
      const option = element('option', label);
      option.value = value;
      input.append(option);
    }
    delete attributes.options;
  } else if (type !== 'textarea') {
    input.type = type;
  } else {
    input.rows = 3;
  }
  if (type === 'checkbox') input.checked = !!value;
  else input.value = type === 'datetime-local' ? collectibleTime(value) : value ?? '';
  for (const [key, value] of Object.entries(attributes)) input[key] = value;
  labelled(parent, title, input);
  return input;
}

function collectibleValue(input) {
  if (input.type === 'checkbox') return input.checked;
  if (input.type === 'number') return input.value === '' ? null : input.valueAsNumber;
  if (input.type === 'datetime-local') return new Date(input.value).getTime();
  return input.value;
}

async function browseCollectibles(offset = collectibleOffset) {
  const kind = collectibleKind();
  const response = await api(`/collectibles/${kind}?q=${encodeURIComponent(byId('collectible-query').value)}&offset=${offset}`);
  if (selectedView !== 'collectibles' || kind !== collectibleKind()) return;
  collectibleOffset = offset;
  byId('collectible-count').textContent = `${response.total} record${response.total === 1 ? '' : 's'}`;
  byId('collectible-prev').disabled = !offset;
  byId('collectible-next').disabled = offset + collectiblePageSize >= response.total;
  byId('collectible-results').replaceChildren(...response.rows.map(row => {
    const tr = element('tr');
    const headline = element('td', `#${row.id} - ${row.name}`);
    const details = element('td', kind === 'cards' ? `${row.character || ''} - ${collectibleRarities.find(r => r[0] === row.rarity)?.[1] || row.rarity}` :
      `${Date.now() >= row.end_at ? 'Ended' : Date.now() < row.start_at ? 'Scheduled' : 'Ongoing'} - ${row.asset_name}`);
    const controls = element('td');
    controls.append(
      button('Edit', () => openCollectible(row.id, false).catch(error => status(error.message,true))),
      ' ',
      button('Duplicate', () => openCollectible(row.id, true).catch(error => status(error.message,true))),
    );
    tr.append(headline, details, controls);
    return tr;
  }));
}

async function openCollectible(id, duplicate, template, preserve = false) {
  if (!preserve && !discardCollectibleEdit()) return;
  const kind = collectibleKind();
  const generation = ++collectibleBusy;
  const info = await api(collectibleUrl(kind,id,template));
  if (selectedView !== 'collectibles' || collectibleKind() !== kind || generation !== collectibleBusy) return;
  collectibleForm = { kind, id, template, duplicate, info, pool:info.pool.map(row => ({ ...row })), poolDirty:false, ratesDirty:false };
  collectibleDirty = false;
  collectiblePoolOffset = 0;
  byId('collectible-pool-filter').value = '';
  byId('collectible-card-query').value = '';
  byId('collectible-card-matches').replaceChildren();
  paintCollectible();
  if (kind === 'gachas' && !duplicate) await checkGachaMetadata();
  byId('collectible-detail').scrollIntoView({ block:'start' });
}

function paintCollectible() {
  const { kind, id, info, duplicate } = collectibleForm;
  const isCard = kind === 'cards';
  const noun = isCard ? 'card' : 'gacha';
  const fields = { ...info.fields };
  const wrapper = byId('collectible-fields');
  wrapper.replaceChildren();
  byId('collectible-detail').hidden = false;
  byId('collectible-title').textContent = duplicate ? `New ${noun} from #${id}` : `Edit ${noun} #${id}`;
  const note = byId('collectible-note');
  byId('collectible-gacha-metadata').hidden = isCard || duplicate;
  if (!isCard) note.textContent = duplicate ? 'Creates a new banner' : `Banner type: ${info.type}`;
  const controls = {};
  if (duplicate) {
    collectibleForm.newId = collectibleInput(wrapper, 'New ID', 'number', info.suggested_id, {min:1,max:2147483647,required:true});
    fields.name = `Example ${noun}`;
    if (isCard) {
      fields.release_at = Date.now();
      fields.skill_name = 'Example skill';
      fields.quote = 'Example quote';
      fields.flavor = 'Example flavor text';
    } else {
      fields.start_at = Date.now();
      fields.end_at = Date.now() + 7*86400000;
      fields.show_period = true;
      fields.summary = 'Example summary';
      fields.description = 'Example desc';
    }
  }
  const spec = [
    ['name', 'Name', 'text', {required:true,maxLength:160}],
    ['asset_name','Asset bundle name','text',{required:true,pattern:'[a-z0-9._\\-]+',maxLength:150}],
    ...(isCard ? [
      ['character_id','Character','select',{required:true,options:info.choices.characters.map(character => ({
        value:character.id, label:character.name || `#${character.id}`
      }))}],
      ['rarity','Rarity','select',{required:true,options:info.choices.rarities.map(({cardRarityType:rarity}) => ({
        value:rarity, label:collectibleRarities.find(([id]) => id === rarity)?.[1] || rarity
      }))}],
      ['attribute','Attribute','select',{options:['cool','cute','happy','mysterious','pure']}],
      ['release_at','Release (local time)','datetime-local',{step:1,required:true}],
      ['skill_name','Skill name','text',{required:true,maxLength:160}],
      ['quote','Gacha quote','textarea',{maxLength:1000}],['flavor','Flavor text','textarea',{maxLength:4000}],
    ] : [
      ['start_at','Opens (local time)','datetime-local',{step:1,required:true}],
      ['end_at','Closes (local time)','datetime-local',{step:1,required:true}],
      ['show_period','Show dates in-game','checkbox'],
      ['summary','Summary','textarea',{maxLength:16000}],['description','Details','textarea',{maxLength:16000}],
    ]),
  ];
  for (const [key,label,type,options] of spec) controls[key] = collectibleInput(wrapper,label,type,fields[key],options);
  collectibleForm.controls = controls;
  if (isCard) {
    const showRarity = () => {
      const rarity = info.choices.rarities.find(row => row.cardRarityType === controls.rarity.value);
      if (!rarity) {
        note.textContent = 'Select a rarity.';
        return;
      }
      const training = rarity.trainingMaxLevel ? ` - Level ${rarity.trainingMaxLevel} after special training` : '';
      const change = rarity.cardRarityType === fields.rarity ? '' : ' Saving will affect the rarity, are you sure?';
      note.textContent = `Level ${rarity.maxLevel} cap${training}.${change}`;
    };
    controls.rarity.addEventListener('change', showRarity);
    showRarity();
  }
  byId('collectible-pool-settings').hidden = isCard;
  if (!isCard) {
    const rates = byId('collectible-rates');
    rates.replaceChildren();
    collectibleForm.rateControls = collectibleRarities.map(([key,label]) => {
      const input = collectibleInput(rates, `${label} rate (%)`,'number',info.rates[key] || 0,{min:0,max:100,step:'any',required:true});
      input.addEventListener('input',()=>{ collectibleForm.ratesDirty = true; });
      return [key,input];
    });
    const options = byId('collectible-options');
    options.replaceChildren();
    collectibleForm.costControls = duplicate
      ? [['single_cost',collectibleInput(options,'Single pull crystals','number',300,{min:0,max:2147483647})],
         ['ten_cost',collectibleInput(options,'10-pull crystals (blank disables)','number',3000,{min:0,max:2147483647})]]
      : (info.options || []).filter(option => ['jewel','paid_jewel','gacha_ticket'].includes(option.costResourceType))
        .map(option => [option.id,collectibleInput(options,
          `${option.spinCount} pull - ${({jewel:'crystals',paid_jewel:'paid crystals',gacha_ticket:'tickets'})[option.costResourceType]} (#${option.id})`,
          'number', option.costResourceQuantity,{required:true,min:option.costResourceType==='jewel'?0:1,max:2147483647})]);
    paintCollectiblePool();
  }
  byId('collectible-assets').hidden = duplicate;
  byId('collectible-publish-data').disabled = duplicate;
  byId('collectible-publish-assets').disabled = duplicate;
  if (!duplicate) {
    byId('collectible-gacha-metadata-template').value = collectibleForm.template || '';
    byId('collectible-donor').value = collectibleForm.template || '';
    showCollectibleSlots(info.slots);
  }
}

function paintCollectiblePool() {
  const filter = byId('collectible-pool-filter').value.trim().toLowerCase();
  const rows = collectibleForm.pool.filter(row=>!filter || `${row.card_id} ${row.name || ''}`.toLowerCase().includes(filter));
  const total = rows.length;
  collectiblePoolOffset = Math.min(collectiblePoolOffset, Math.floor(Math.max(0,total-1)/15)*15);
  byId('collectible-pool-count').textContent = `${total} shown - ${collectibleForm.pool.length} in pool`;
  byId('collectible-pool-prev').disabled = collectiblePoolOffset === 0;
  byId('collectible-pool-next').disabled = collectiblePoolOffset+15 >= total;
  byId('collectible-pool').replaceChildren(...rows.slice(collectiblePoolOffset,collectiblePoolOffset+15).map(card => {
    const tr = element('tr');
    tr.append(element('td',`#${card.card_id} - ${card.name || 'Card'}`));
    const controls = [['weight','number'],['featured','checkbox']];
    for (const [key,type] of controls) {
      const cell = element('td');
      const input = element('input');
      input.type = type;
      input.setAttribute('aria-label', `${key} for card ${card.card_id}`);
      if (type === 'checkbox') input.checked = card[key];
      else { input.value = card[key] ?? ''; input.min = 0; input.max = 1000000000; input.required = true; }
      input.addEventListener('input',()=>{ card[key] = collectibleValue(input); collectibleForm.poolDirty = true; });
      cell.append(input);
      tr.append(cell);
    }
    const action = element('td');
    action.append(button('Remove',()=>{
      collectibleForm.pool = collectibleForm.pool.filter(row=>row !== card);
      collectibleDirty = collectibleForm.poolDirty = true;
      paintCollectiblePool();
    }));
    tr.append(action);
    return tr;
  }));
}

function selectedCollectibleSlot() {
  return collectibleForm?.info.slots.find(slot=>slot.path === byId('collectible-slot').value);
}

function showCollectibleSlots(slots, selected = '') {
  const dropdown = byId('collectible-slot');
  dropdown.replaceChildren(...slots.map(slot=>{
    const option = element('option', `${slot.label} - ${slot.path}`);
    option.value = slot.path;
    return option;
  }));
  if (slots.some(slot=>slot.path===selected)) dropdown.value=selected;
  updateCollectibleSlot();
}

function updateCollectibleSlot() {
  byId('collectible-upload').reset();
  const slot = selectedCollectibleSlot();
  byId('collectible-template-bundle').disabled = !slot?.template;
  byId('collectible-template-entry').disabled = !slot?.template;
  byId('collectible-upload').hidden = !slot || !collectibleForm.info.indexed;
  const templateNote = slot?.template
    ? ` - Template ${slot.template.bundleName}`
    : ' - Enter a template record ID to load source files.';
  byId('collectible-asset-note').textContent = slot
    ? `${slot.cached ? 'Cached' : slot.entry ? 'Indexed' : 'Missing'} - Target ${slot.path}${templateNote}${collectibleForm.info.shared_assets > 1 ? ` - ${collectibleForm.info.shared_assets} records use this asset name.` : ''}`
    : 'No bundle slots available.';
}

async function reloadCollectibleAssets() {
  if (!collectibleForm || collectibleForm.duplicate) return;
  const form = collectibleForm;
  const target = collectiblePlatform();
  const donor = byId('collectible-donor').valueAsNumber || null;
  const selection = byId('collectible-slot').value;
  const info = await api(collectibleUrl(form.kind,form.id,donor));
  if (form !== collectibleForm || target !== collectiblePlatform()) return;
  form.template = donor;
  form.info.slots = info.slots;
  form.info.indexed = info.indexed;
  showCollectibleSlots(info.slots,selection);
}

function downloadCollectible(blob, name, extension) {
  const stem = name.split('/').slice(-2).join('_');
  saveDownload(blob, `${stem}.${extension}`);
}

byId('collectible-edit').addEventListener('input',()=>{ collectibleDirty = true; });
bind('collectible-search','submit',()=>browseCollectibles(0));
bind('collectible-kind','change',async()=>{
  if (!discardCollectibleEdit()) { byId('collectible-kind').value = collectibleForm.kind; return; }
  collectibleForm = null;
  collectibleDirty = false;
  byId('collectible-detail').hidden = true;
  await browseCollectibles(0);
});
bind('collectible-prev','click',()=>browseCollectibles(Math.max(0,collectibleOffset-collectiblePageSize)));
bind('collectible-next','click',()=>browseCollectibles(collectibleOffset+collectiblePageSize));
bind('collectible-pool-prev','click',()=>{collectiblePoolOffset-=15;paintCollectiblePool();});
bind('collectible-pool-next','click',()=>{collectiblePoolOffset+=15;paintCollectiblePool();});
byId('collectible-pool-filter').addEventListener('input',event=>{
  event.stopPropagation();
  collectiblePoolOffset=0;
  paintCollectiblePool();
});
byId('collectible-card-query').addEventListener('input',event=>event.stopPropagation());
bind('collectible-find-card','click',async()=>{
  const form = collectibleForm;
  const q = byId('collectible-card-query').value.trim();
  if (!q) throw new Error('Enter a card name or ID.');
  const {rows} = await api(`/collectibles/cards?q=${encodeURIComponent(q)}`);
  if (form !== collectibleForm) return;
  const matches = rows.slice(0,12);
  byId('collectible-card-matches').replaceChildren(...(matches.length ? matches.map(row=>button(`Add #${row.id} - ${row.name}`,()=>{
    if (form.pool.some(card=>card.card_id===row.id)) { status('This card is already in the pool.'); return; }
    form.pool.unshift({card_id:row.id,name:row.name,weight:1,featured:false});
    collectiblePoolOffset = 0;
    byId('collectible-pool-filter').value = '';
    collectibleDirty = form.poolDirty = true;
    paintCollectiblePool();
  })) : [element('span','No matching cards.')]));
});
bind('collectible-clear-pool','click',()=>{ collectibleForm.pool=[]; collectibleDirty=collectibleForm.poolDirty=true; paintCollectiblePool(); });

bind('collectible-edit','submit',async()=>{
  const form = collectibleForm;
  const fields = Object.fromEntries(Object.entries(form.controls).map(([key,input])=>[key,collectibleValue(input)]));
  if (form.kind === 'cards') fields.character_id = Number(fields.character_id);
  const body = { revision:form.info.revision,fields };
  if (form.duplicate) {
    body.id = form.newId.valueAsNumber;
    body.template_id=form.id;
  }
  if (form.kind === 'gachas') {
    if (form.duplicate || form.ratesDirty) body.rates = Object.fromEntries(form.rateControls.map(([key,input])=>[key,input.valueAsNumber]).filter(([,rate])=>rate>0));
    if (form.duplicate || form.poolDirty) body.pool = form.pool.map(({card_id,weight,featured})=>({card_id,weight,featured}));
    const costs = Object.fromEntries(form.costControls.map(([key,input])=>[key,collectibleValue(input)]));
    if (form.duplicate) Object.assign(body,costs);
    else body.costs=costs;
  }
  const {id} = await api(`/collectibles/${form.kind}${form.duplicate ? '' : `/${form.id}`}`, json(form.duplicate?'POST':'PUT',body));
  if (collectibleForm === form) {
    collectibleDirty = false;
    if (form.duplicate) byId('collectible-query').value = String(id);
    await browseCollectibles(form.duplicate ? 0 : collectibleOffset);
    await openCollectible(id,false,form.duplicate ? form.id : form.template,true);
  }
  status(`Saved #${id}.`);
});
bind('collectible-platform','change',reloadCollectibleAssets);
bind('collectible-use-donor','click',reloadCollectibleAssets);
bind('collectible-slot','change',async()=>updateCollectibleSlot());
bind('collectible-template-entry','click',async()=>{
  const entry=selectedCollectibleSlot()?.template;
  if (entry) downloadCollectible(new Blob([JSON.stringify(entry,null,2)],{type:'application/json'}),entry.bundleName,'json');
});
bind('collectible-template-bundle','click',async()=>{
  const slot=selectedCollectibleSlot();
  if (!slot?.template) return;
  const target=collectiblePlatform();
  if (!slot.template_cached) {
    const {results}=await api(`/assets/${target}/fetch`,json('POST',{names:[slot.template.bundleName]}));
    if (results[0]?.status==='failed') throw new Error(results[0].error);
  }
  const bundle=await api(bundleObjectPath(target,slot.template.bundleName),{blob:true});
  downloadCollectible(bundle,slot.template.bundleName,'bundle');
  status(`Downloaded the template. Rename it to ${slot.path} in the bundle editor if you\'re adding new artwork.`);
});
bind('collectible-upload','submit',async()=>{
  const slot=selectedCollectibleSlot();
  const target=collectiblePlatform();
  const bundle=byId('collectible-bundle-file').files[0];
  const entry=JSON.parse(await byId('collectible-entry-file').files[0].text());
  if (!entry || entry.bundleName!==slot.path) throw new Error(`Repack the bundle using target path ${slot.path} before uploading.`);
  await uploadBundle(target,entry,bundle);
  await reloadCollectibleAssets();
  status(`Uploaded ${slot.path}.`);
});
bind('collectible-publish-data','click',()=>{
  if (collectibleDirty) throw new Error('Save your changes before publishing.');
  return publishVersion('data');
});
bind('collectible-publish-assets','click',()=>publishVersion('asset'));

function portraitUrl() {
  return `/assets/${byId('portrait-platform').value}/card-portraits`;
}

function updatePortraitControls() {
  byId('portrait-scan').disabled = portraitsBusy;
  byId('portrait-platform').disabled = portraitsBusy;
  byId('portrait-publish').disabled = portraitsBusy;
  byId('portrait-build').disabled = portraitsBusy || !portraitRows.some(row => row.custom || row.artwork_cached);
  for (const control of byId('portrait-rows').querySelectorAll('input, button')) {
    control.disabled = portraitsBusy;
  }
}

function resetPortraits() {
  portraitRows = [];
  byId('portrait-list').hidden = true;
  byId('portrait-rows').replaceChildren();
  byId('portrait-status').textContent = '';
  updatePortraitControls();
}

async function withPortraits(message, action) {
  if (portraitsBusy) return;
  portraitsBusy = true;
  updatePortraitControls();
  const note = byId('portrait-status');
  note.textContent = message;
  try {
    await action();
  } catch (error) {
    note.textContent = error.message;
  } finally {
    portraitsBusy = false;
    updatePortraitControls();
  }
}

function showMissingPortraits(rows) {
  portraitRows = rows;
  byId('portrait-list').hidden = rows.length === 0;
  byId('portrait-rows').replaceChildren(...rows.map(row => {
    const tr = element('tr');
    const title = row.cards.map(card => `#${card.id}${card.name ? ` - ${card.name}` : ''}`).join(', ');
    const name = element('td');
    name.append(element('strong', title), element('br'), element('code', row.asset_name));
    const source = row.custom ? 'Custom portrait saved' : row.artwork_cached ? 'Center crop' : 'Cache the full artwork bundle';
    const controls = element('td');
    const path = `${portraitUrl()}/${encodeURIComponent(row.asset_name)}`;
    const input = element('input');
    input.type = 'file';
    input.accept = 'image/png,image/jpeg,image/webp';
    input.setAttribute('aria-label', `Upload a custom portrait for ${row.asset_name}`);
    input.addEventListener('change', () => {
      const image = input.files[0];
      if (!image) return;
      return withPortraits('Validating portrait...', async () => {
        try {
          await api(path, { method:'PUT', body:image });
          row.custom = true;
          showMissingPortraits(portraitRows);
          byId('portrait-status').textContent = `Saved custom portrait for ${row.asset_name}.`;
        } finally {
          input.value = '';
        }
      });
    });
    controls.append(input);
    if (row.custom) {
      controls.append(button('Use center crop', () => withPortraits('Removing custom portrait...', async () => {
        await api(path, { method:'DELETE' });
        row.custom = false;
        showMissingPortraits(portraitRows);
        byId('portrait-status').textContent = `Removed custom portrait for ${row.asset_name}.`;
      })));
    }
    tr.append(name, element('td', source), controls);
    return tr;
  }));
  updatePortraitControls();
}

byId('portrait-platform').addEventListener('change', resetPortraits);
byId('portrait-scan').addEventListener('click', () => withPortraits('Checking thumbnail/chara...', async () => {
  const { rows } = await api(portraitUrl());
  showMissingPortraits(rows);
  byId('portrait-status').textContent = rows.length
    ? `${rows.length} missing portrait${rows.length === 1 ? '' : 's'} with indexed artwork.`
    : 'All cards with indexed artwork have a normal portrait.';
}));
byId('portrait-build').addEventListener('click', () => withPortraits('Regenerating thumbnail/chara...', async () => {
  const { added } = await api(portraitUrl(), { method:'POST' });
  showMissingPortraits(portraitRows.filter(row => !added.includes(row.asset_name)));
  byId('portrait-status').textContent = added.length
    ? `Added ${added.length} portrait${added.length === 1 ? '' : 's'}.`
    : 'No missing portraits were ready to add. Check for missing thumbnails again so you can refresh the list.';
}));
bind('portrait-publish', 'click', () => publishVersion('asset'));

async function checkGachaMetadata() {
  const form = collectibleForm;
  if (!form || form.kind !== 'gachas' || form.duplicate) return;
  const node = byId('collectible-gacha-metadata-status');
  node.textContent = 'Checking metadata...';
  const input = byId('collectible-gacha-metadata-template');
  const donor = input.valueAsNumber || form.template;
  try {
    const result = await api(`/collectibles/gachas/${form.id}/metadata${donor ? `?template_id=${donor}` : ''}`);
    if (form !== collectibleForm) return;
    input.value = result.template_id || form.template || '';
    node.textContent = result.platforms.map(row => `${row.platform === 'ios' ? 'iOS' : 'Android'}: ${row.registered ? 'registered' : 'missing registration'}`).join(' - ');
  } catch (error) {
    if (form === collectibleForm) node.textContent = error.message;
  }
}
bind('collectible-gacha-metadata-check', 'click', checkGachaMetadata);
bind('collectible-gacha-metadata-register', 'click', async () => {
  const form = collectibleForm;
  if (!form || form.kind !== 'gachas' || form.duplicate) return;
  const template = byId('collectible-gacha-metadata-template').valueAsNumber;
  if (!Number.isSafeInteger(template) || template < 1) throw new Error('Enter the original gacha ID.');
  await api(`/collectibles/gachas/${form.id}/metadata`, json('POST', {template_id:template}));
  if (form === collectibleForm) await checkGachaMetadata();
  status('Missing metadata added.');
});