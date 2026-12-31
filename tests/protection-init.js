(async () => {
  try {
    const lists = await Promise.race([
      typeof vAPI !== 'undefined' && vAPI.messaging
        ? vAPI.messaging.send('dashboard', {what: 'getLists'}) : undefined,
      new Promise(resolve => setTimeout(resolve, 1500)),
    ]);
    if (!lists?.available) { document.title = 'VOLTEIA_FILTERS_RETRY'; return; }
    const saved = await vAPI.messaging.send('dashboard', {
      what: 'writeUserFilters', content: '*/blocked-volteia.js$script', enabled: true, trusted: false,
    });
    if (saved?.error) throw Error(saved.error);
    await vAPI.messaging.send('dashboard', {what: 'reloadAllFilters'});
    const filters = await vAPI.messaging.send('dashboard', {what: 'readUserFilters'});
    if (!filters?.enabled || !filters.content.includes('blocked-volteia.js')) {
      throw Error('Filter setup was not persisted');
    }
    document.title = 'VOLTEIA_FILTERS_READY';
  } catch (error) {
    document.title = 'VOLTEIA_FILTERS_ERROR ' + String(error);
  }
})();
