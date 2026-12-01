'use strict';

const get = id => document.getElementById(id);
const number = new Intl.NumberFormat();
const when = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
const node = (tag, text, className) => {
  const item = document.createElement(tag);
  if (text !== undefined) item.textContent = text;
  if (className) item.className = className;
  return item;
};

function feedback(text) {
  get('feedback').textContent = text;
  get('feedback').hidden = !text;
}

function login() {
  get('sign-in').hidden = false;
  get('player').hidden = true;
  get('sign-out').hidden = true;
}

function player(data) {
  renderOngoingGachas(get('player-gachas'), data.gachas);
  get('player-name').textContent = data.name || 'Player';
  get('rank').textContent = number.format(data.rank);
  get('profile-word').textContent = data.profile_word || '';
  get('profile-word').hidden = !data.profile_word;
  const stats = [
    ['Free crystals', data.balances.free_crystals], ['Paid crystals', data.balances.paid_crystals],
    ['Coins', data.balances.coin], ['Bonus Energy', data.boost], ['Cards', data.card_count], ['Songs', data.song_count],
  ];
  get('player-stats').replaceChildren(...stats.map(([label, value]) => {
    const entry = node('div');
    entry.append(node('dt', label), node('dd', number.format(value)));
    return entry;
  }));
  get('deck-title').textContent = data.deck.name || `Slot ${data.deck.slot}`;
  get('deck-cards').replaceChildren(...data.deck.cards.map(card => {
    const entry = node('li', undefined, card?.leader ? 'leader' : '');
    const art = node('div', undefined, 'art');
    const fallback = node('span', card ? 'Card art unavailable' : 'Empty slot');
    art.append(fallback);
    entry.append(art);
    if (card) {
      const image = node('img');
      image.alt = '';
      image.loading = 'lazy';
      image.addEventListener('load', () => { fallback.hidden = true; }, { once: true });
      image.addEventListener('error', () => image.remove(), { once: true });
      image.src = card.thumbnail;
      art.append(image);
      const detail = node('div', undefined, 'card-details');
      detail.append(node('strong', card.name || `Card #${card.id}`));
      const role = card.leader ? ' (Leader)' : card.sub_leader ? ' (Sub-leader)' : '';
      detail.append(node('span', `Lv. ${card.level}${role}`));
      entry.append(detail);
    }
    return entry;
  }));
  get('show-rows').replaceChildren(...data.recent_shows.map(show => {
    const tr = node('tr');
    const label = show.mode === 'challenge' ? ' - Challenge' : show.auto ? ' - Auto' : '';
    const result = show.cleared ? show.score_rank.replace('rank_', '').toUpperCase() : 'Failed';
    for (const value of [
      show.title + label, show.difficulty, number.format(show.score), result, when.format(show.completed_at),
    ]) tr.append(node('td', value));
    return tr;
  }));
  get('show-table').hidden = !data.recent_shows.length;
  get('no-shows').hidden = !!data.recent_shows.length;
  get('sign-in').hidden = true;
  get('player').hidden = false;
  get('sign-out').hidden = false;
}

async function session(options = {}) {
  const response = await fetch('/player/api/session', { cache: 'no-store', ...options });
  if (response.status === 204) return null;
  const result = await response.json().catch(() => ({}));
  if (!response.ok) throw Object.assign(new Error(result.error || 'The dashboard could not load.'), { status: response.status });
  return result;
}

get('login-form').addEventListener('submit', async event => {
  event.preventDefault();
  const button = event.submitter || get('login-form').querySelector('button[type="submit"]');
  button.disabled = true;
  feedback('');
  const password = get('transfer-password');
  try {
    player(await session({
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ transfer_id: get('transfer-id').value, password: password.value }),
    }));
    password.value = '';
  } catch (error) {
    feedback(error.message);
    password.focus();
  } finally {
    button.disabled = false;
  }
});

get('sign-out').addEventListener('click', async () => {
  try { await session({ method: 'DELETE' }); login(); feedback(''); }
  catch (error) { feedback(error.message); }
});

session().then(player).catch(error => {
  login();
  if (error.status !== 401) feedback(error.message);
});
