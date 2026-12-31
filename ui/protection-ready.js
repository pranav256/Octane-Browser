(async () => {
  try {
    const lists = await Promise.race([
      typeof vAPI !== 'undefined' && vAPI.messaging
        ? vAPI.messaging.send('dashboard', {what: 'getLists'}) : undefined,
      new Promise(resolve => setTimeout(resolve, 1500)),
    ]);
    document.title = lists?.available
      ? 'VOLTEIA_PROTECTION_READY' : 'VOLTEIA_PROTECTION_RETRY';
  } catch {
    document.title = 'VOLTEIA_PROTECTION_RETRY';
  }
})();
