'use strict';

function renderOngoingGachas(container, banners = []) {
  const create = (tag, text) => {
    const node = document.createElement(tag);
    if (text !== undefined) node.textContent = text;
    return node;
  };
  if (!banners.length) {
    const empty = create('p', 'No gachas are running right now.');
    empty.className = 'ongoing-note';
    container.replaceChildren(empty);
    return;
  }
  const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  const number = new Intl.NumberFormat();
  const list = create('ul');
  list.className = 'ongoing-gachas';
  for (const banner of banners) {
    const item = create('li');
    item.append(create('strong', banner.name || `Gacha #${banner.id}`));
    const closing = banner.end_at > 3_800_000_000_000 ? 'Long-running' : `Ends ${date.format(banner.end_at)}`;
    const detail = create('p', closing + (banner.new_account ? ' - \'new player\' banner' : ''));
    detail.className = 'ongoing-note';
    item.append(detail);
    const costs = [...new Set((banner.options || []).map(option => {
      const amount = option.quantity ? number.format(option.quantity) : 'Free';
      const unit = { jewel: 'crystals', paid_jewel: 'paid crystals', gacha_ticket: 'tickets' }[option.currency];
      const cost = option.quantity && unit ? `${amount} ${unit}` : amount;
      return `${option.draws} pull${option.draws === 1 ? '' : 's'} - ${cost}${option.requires_pass ? ' (pass)' : ''}`;
    }))];
    if (costs.length) item.append(create('p', costs.join('  /  ')));
    if (banner.featured?.length) {
      const detail = create('details');
      detail.append(create('summary', 'Featured cards'), create('p', banner.featured.join(' - ')));
      item.append(detail);
    }
    list.append(item);
  }
  container.replaceChildren(list);
}
