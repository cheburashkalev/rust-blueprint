(() => {
  const search = document.querySelector('#search');
  const group = document.querySelector('#group');
  const status = document.querySelector('#results');
  const cards = [...document.querySelectorAll('.node')];
  const params = new URLSearchParams(location.search);
  search.value = params.get('q') || '';
  if ([...group.options].some(o => o.value === params.get('group'))) group.value = params.get('group');
  const normalize = s => s.toLocaleLowerCase('ru').replaceAll('ё','е').trim();
  const indexed = cards.map(card => ({card, words: normalize(card.dataset.search)}));
  function filter(updateUrl = true) {
    const words = normalize(search.value).split(/\s+/).filter(Boolean);
    let found = 0;
    for (const entry of indexed) {
      const show = (!group.value || group.value === entry.card.dataset.group) && words.every(word => entry.words.includes(word));
      entry.card.hidden = !show;
      found += Number(show);
    }
    status.textContent = found ? 'Показано: ' + found + ' из ' + cards.length : 'Ничего не найдено. Смените группу или попробуйте другое название.';
    if (!updateUrl) return;
    const next = new URL(location.href);
    for (const [key,value] of [['q',search.value.trim()],['group',group.value]]) {
      if (value) next.searchParams.set(key,value); else next.searchParams.delete(key);
    }
    if (next.hash.startsWith('#node-') && document.getElementById(next.hash.slice(1))?.hidden) next.hash = 'catalog';
    history.replaceState(null,'',next);
  }
  function reveal() {
    const target = document.getElementById(location.hash.slice(1));
    if (!target?.classList.contains('node')) return;
    if (target.hidden) { search.value = ''; group.value = ''; filter(); }
    target.open = true;
    requestAnimationFrame(() => target.scrollIntoView({block:'start'}));
  }
  search.addEventListener('input', () => filter());
  group.addEventListener('change', () => filter());
  document.querySelector('#reset').addEventListener('click', () => {
    search.value = ''; group.value = ''; filter(); search.focus();
  });
  document.addEventListener('keydown', ev => {
    const active = document.activeElement;
    if (ev.key === '/' && !ev.ctrlKey && !ev.metaKey && !active.matches('input,select,textarea,[contenteditable=true]')) {
      ev.preventDefault(); search.focus();
    }
  });
  window.addEventListener('hashchange',reveal);
  document.querySelector('#controls').hidden = false;
  filter(false);
  reveal();
})();
