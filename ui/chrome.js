(() => {
  'use strict';
  const $ = id => document.getElementById(id);
  const icons = JSON.parse($('icon-data').textContent);
  const iconSources = new Map();
  const makeIcon = name => {
    const build = ([tag, attrs, children = []]) => {
      const node = document.createElementNS('http://www.w3.org/2000/svg', tag);
      for (const [key, value] of Object.entries(attrs)) if (key !== 'xmlns') node.setAttribute(key, value);
      node.setAttribute('aria-hidden', 'true');
      for (const child of children) node.append(build(child));
      return node;
    };
    const image = document.createElement('img');
    image.className = 'icon';
    image.alt = '';
    image.setAttribute('aria-hidden', 'true');
    if (!iconSources.has(name)) iconSources.set(name, 'data:image/svg+xml,' + encodeURIComponent(new XMLSerializer().serializeToString(build(icons[name] || icons.Globe)).replaceAll('currentColor', '#b8bec6')));
    image.src = iconSources.get(name);
    return image;
  };
  document.querySelectorAll('[data-icon]').forEach(el => el.append(makeIcon(el.dataset.icon)));
  // Servo's SVG image decoder needs the approved dark palette as an explicit fill.
  const logo = 'data:image/svg+xml,' + encodeURIComponent($('logo-data').textContent.replaceAll('currentColor', '#f0f4f8'));
  document.querySelectorAll('[data-logo]').forEach(el => {
    const image = document.createElement('img');
    image.className = 'volteia-logo'; image.alt = ''; image.setAttribute('aria-hidden', 'true');
    image.src = logo; el.append(image);
  });
  const send = (command, args = {}) => window.ipc?.postMessage(JSON.stringify({command, ...args}));
  const button = (label, icon, run, className = '') => {
    const el = document.createElement('button'); el.type = 'button'; el.className = className;
    if (icon) el.append(makeIcon(icon));
    if (label) { el.title = label; el.setAttribute('aria-label', label); }
    el.addEventListener('click', run); return el;
  };
  const text = (tag, value, className = '') => { const el = document.createElement(tag); el.textContent = value; el.className = className; return el; };
  const host = url => { try { return new URL(url).hostname; } catch { return url; } };
  let state = {tabs:[], spaces:[], history:[], bookmarks:[], messages:[], closedTabs:[], settings:{assistant:true,show_recent:true,memory_saver:true}, protection:{}};
  let libraryMode = 'bookmarks';
  let dialogOpener = null;
  let pendingGoal = '';
  let renderedMessages = '';
  let renderedApproval = '';
  let renderedTab = null;
  let renderedTabs = '';
  let renderedSpaces = '';
  let renderedFavorites = '';
  let renderedRecent = '';
  let dragTab = null;
  const active = () => state.tabs.find(tab => tab.id === state.active);
  const closeDialog = dialog => { dialog.close(); send('overlay', {open:false}); dialogOpener?.focus(); };
  const openDialog = dialog => { dialogOpener = document.activeElement; send('overlay', {open:true}); dialog.showModal(); };
  document.querySelectorAll('dialog').forEach(dialog => {
    dialog.addEventListener('cancel', e => { e.preventDefault(); closeDialog(dialog); });
    dialog.querySelector('.dialog-close')?.addEventListener('click', () => closeDialog(dialog));
    dialog.addEventListener('click', e => { if (e.target === dialog) { const r = dialog.getBoundingClientRect(); if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) closeDialog(dialog); } });
  });
  const navigate = url => { send('navigate', {url}); };
  $('address-form').addEventListener('submit', e => { e.preventDefault(); $('address').blur(); navigate($('address').value); });
  $('search-form').addEventListener('submit', e => { e.preventDefault(); navigate($('search').value); });
  $('new-tab').onclick = () => send('new_tab');
  $('back').onclick = () => send('back'); $('forward').onclick = () => send('forward'); $('reload').onclick = () => send('reload');
  $('bookmark').onclick = () => send('bookmark');
  const downloadRows = new Map();
  const fileSize = bytes => bytes < 1024 ? `${bytes} B` : bytes < 1048576 ? `${(bytes/1024).toFixed(1)} KB` : `${(bytes/1048576).toFixed(1)} MB`;
  const renderDownloads = () => {
    const items=state.downloads||[], ids=new Set(items.map(item=>item.id));
    for(const [id,row] of downloadRows)if(!ids.has(id)){row.remove();downloadRows.delete(id);}
    const count=items.filter(item=>['choosing','downloading'].includes(item.state)).length;
    $('downloads-label').textContent=count?`Downloads · ${count}`:'Downloads';
    const summary=count?`${count} download${count===1?'':'s'} active`:`${items.length} download${items.length===1?'':'s'} this session`;
    if($('downloads-status').textContent!==summary)$('downloads-status').textContent=summary;
    $('downloads-empty').hidden=items.length>0;$('clear-downloads').disabled=!items.some(item=>!['choosing','downloading'].includes(item.state));
    for(const item of items){
      let row=downloadRows.get(item.id);
      if(!row){
        row=document.createElement('article');row.className='download-item';
        const heading=text('h3',''),source=text('p','','download-source'),status=text('p','','download-state'),progress=document.createElement('progress');
        const cancel=button('Cancel download',null,()=>send('cancel_download',{id:item.id}),'secondary');cancel.textContent='Cancel';
        const reveal=button('Show in folder',null,()=>send('reveal_download',{id:item.id}),'secondary');reveal.textContent='Show in folder';
        const actions=document.createElement('div');actions.className='download-actions';actions.append(cancel,reveal);
        row.append(heading,source,progress,status,actions);row.parts={heading,source,status,progress,cancel,reveal};downloadRows.set(item.id,row);
        const index=items.indexOf(item);$('downloads-items').insertBefore(row,$('downloads-items').children[index]||null);
      }
      const p=row.parts,live=['choosing','downloading'].includes(item.state);
      p.heading.textContent=item.name;p.source.textContent=item.source;
      const label={choosing:'Choosing location',downloading:'Saving',completed:'Completed',cancelled:'Cancelled',interrupted:'Interrupted'}[item.state]||'Interrupted';
      const amount=fileSize(item.received||0)+(item.total?` of ${fileSize(item.total)}`:'');
      p.status.textContent=`${label}${item.state==='choosing'?'':` · ${amount}`}${item.detail?` — ${item.detail}`:''}`;
      p.progress.hidden=item.state!=='downloading';p.progress.setAttribute('aria-label',`Saving ${item.name}`);
      if(item.total){p.progress.max=item.total;p.progress.value=item.received||0;}else p.progress.removeAttribute('value');
      const cancelling=document.activeElement===p.cancel;
      p.cancel.hidden=!live;p.cancel.setAttribute('aria-label',`Cancel ${item.name}`);p.reveal.hidden=item.state!=='completed';
      if(!live&&cancelling)(item.state==='completed'?p.reveal:$('downloads-dialog').querySelector('.dialog-close')).focus();
    }
  };
  const showDownloads=()=>{renderDownloads();if(!$('downloads-dialog').open)openDialog($('downloads-dialog'));};
  $('downloads-button').onclick=showDownloads;$('clear-downloads').onclick=()=>send('clear_downloads');
  const settingsFields={search:'setting-search',protection:'setting-protection',memory_saver:'setting-memory',assistant:'setting-assistant',show_recent:'setting-recent',block_autoplay:'setting-autoplay'};
  const showSettings=()=>{
    for(const [key,id] of Object.entries(settingsFields)){if(key==='search')$(id).value=state.settings[key];else $(id).checked=!!state.settings[key];}
    $('clear-history-confirm').hidden=true;$('settings-form').hidden=false;openDialog($('settings-dialog'));
  };
  $('settings-button').onclick=showSettings;
  $('page-settings').onclick=showSettings;
  $('settings-form').onsubmit=e=>{e.preventDefault();const settings={};for(const [key,id] of Object.entries(settingsFields))settings[key]=key==='search'?$(id).value:$(id).checked;send('settings',{settings});closeDialog($('settings-dialog'));};
  $('clear-history').onclick=()=>{$('settings-form').hidden=true;$('clear-history-confirm').hidden=false;$('clear-history-cancel').focus();};
  $('clear-history-cancel').onclick=()=>{$('settings-form').hidden=false;$('clear-history-confirm').hidden=true;$('clear-history').focus();};
  $('clear-history-yes').onclick=()=>{send('clear_history');$('clear-history-cancel').click();};
  const renderProtection=()=>{
    const p=state.protection||{};
    $('protection-title').textContent=p.error?'Protection needs attention':!p.ready?'Starting uBlock Origin':p.enabled?'uBlock Origin is on':'Blocking is turned off';
    $('protection-description').textContent=p.error||(p.ready?`uBlock Origin ${p.version}. ${p.enabled?'Ads and trackers are filtered across your tabs.':'You can turn blocking on in Browser settings.'}`:'Waiting for the native extension. Pages wait until protection is ready.');
    $('protection-options').disabled=!p.ready||!p.enabled||!!p.error;
  };
  $('protection-button').onclick=()=>{renderProtection();openDialog($('protection-dialog'));};
  $('protection-settings').onclick=()=>{closeDialog($('protection-dialog'));showSettings();};
  $('protection-options').onclick=()=>{closeDialog($('protection-dialog'));send('protection_options');};
  const showFind=()=>{send('find_open',{open:true});$('find-bar').hidden=false;$('find-query').focus();$('find-query').select();};
  const find=backwards=>{const query=$('find-query').value;if(query)send('find',{query,backwards});};
  $('find-bar').onsubmit=e=>{e.preventDefault();find(false);};
  $('find-query').oninput=()=>{if($('find-query').value)find(false);else $('find-status').textContent='';};
  $('find-previous').onclick=()=>find(true);
  $('find-close').onclick=()=>{send('find_open',{open:false});$('find-bar').hidden=true;$('address').focus();};
  $('find-query').onkeydown=e=>{if(e.key==='Escape'){e.preventDefault();$('find-close').click();}else if(e.key==='Enter'&&e.shiftKey){e.preventDefault();find(true);}};
  const renderTools=()=>{
    $('zoom-reset').textContent=`${Math.round((state.zoom||1)*100)}%`;
    $('mute-page').textContent=active()?.muted?'Unmute tab':'Mute tab';
    const candidates=state.tabs.filter(t=>t.id!==state.active&&t.space===state.space&&t.url!=='volteia://newtab');
    $('split-select').replaceChildren(...candidates.map(t=>{const o=document.createElement('option');o.value=t.id;o.textContent=t.title;return o;}));
    if(!candidates.length){const o=document.createElement('option');o.textContent='Open another page first';$('split-select').append(o);}
    $('split-open').disabled=!candidates.length||active()?.url==='volteia://newtab';$('split-close').hidden=!state.split;
    $('move-space').replaceChildren(...state.spaces.map((name,i)=>{const o=document.createElement('option');o.value=i;o.textContent=name;o.selected=i===state.space;return o;}));
  };
  $('page-tools-button').onclick=()=>{renderTools();openDialog($('page-tools'));};
  for(const [id,delta] of [['zoom-out',-0.1],['zoom-reset',0],['zoom-in',0.1]])$(id).onclick=()=>send('zoom',{delta});
  $('find-page').onclick=()=>{closeDialog($('page-tools'));showFind();};
  $('mute-page').onclick=()=>send('mute_tab');
  $('duplicate-page').onclick=()=>{closeDialog($('page-tools'));send('duplicate_tab');};
  $('split-open').onclick=()=>{const other=Number($('split-select').value);closeDialog($('page-tools'));send('split',{other});};
  $('split-close').onclick=()=>{closeDialog($('page-tools'));send('split',{close:true});};
  $('move-page').onclick=()=>{const space=Number($('move-space').value);closeDialog($('page-tools'));send('move_tab',{space});};
  $('restore-closed').onclick=()=>send('reopen_tab');
  $('agent-toggle').onclick = $('panel-toggle').onclick = () => send('agent_panel', {open:!state.agentOpen});
  $('agent-close').onclick = () => send('agent_panel', {open:false});
  $('space').onchange = () => send('space', {index:Number($('space').value)});
  $('add-space').onclick = () => { $('space-input').value=''; openDialog($('space-dialog')); $('space-input').focus(); };
  $('space-form').onsubmit = e => { e.preventDefault(); const name=$('space-input').value.trim(); if (name) { closeDialog($('space-dialog')); send('add_space',{name}); } };
  $('dismiss-error').onclick = () => send('dismiss_error');
  $('deny').onclick = () => send('approval', {id:state.pending?.id, allow:false});
  $('approve').onclick = () => send('approval', {id:state.pending?.id, allow:true});
  $('stop-agent').onclick = () => send('agent_stop');
  $('agent-form').onsubmit = e => {
    e.preventDefault(); const goal=$('task').value.trim(); if (!goal || state.agentRunning) return;
    if (!state.model) { send('agent_start', {goal}); return; }
    pendingGoal=goal; $('consent-provider').textContent=state.provider || state.model;
    openDialog($('consent'));
  };
  $('task').addEventListener('keydown', e => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); $('agent-form').requestSubmit(); } });
  $('cancel-task').onclick = () => closeDialog($('consent'));
  $('confirm-task').onclick = () => { closeDialog($('consent')); send('agent_start', {goal:pendingGoal}); $('task').value=''; pendingGoal=''; };
  const labels = page => { const el=document.createElement('span'); el.className='page-labels'; el.append(text('strong', page.title || host(page.url)), text('small', host(page.url))); return el; };
  const pageButton = (page, className, run) => { const el=button(page.title || page.url,'Globe',run,className); el.append(labels(page)); return el; };
  const renderTabs = () => {
    const key=JSON.stringify([state.tabs,state.active,state.split,state.space]);
    if(key===renderedTabs)return;
    renderedTabs=key;
    const tabs=state.tabs.filter(t=>t.space===state.space); $('tabs').replaceChildren(); $('pinned-tabs').replaceChildren();
    $('pinned-label').hidden=!tabs.some(t=>t.pinned); $('tab-count').textContent=tabs.filter(t=>!t.pinned).length;
    for (const tab of tabs) {
      const row=document.createElement('div'); row.className='tab-row'+(tab.id===state.active?' active':'')+(tab.id===state.split?' split-tab':'');
      const main=button(tab.title+(tab.sleeping?' (sleeping)':''),tab.url==='volteia://newtab'?'Plus':'Globe',()=>send('switch_tab',{id:tab.id}),'tab-main');
      main.append(text('span',(tab.muted?'Muted · ':'')+(tab.title || 'New tab'))); main.setAttribute('aria-current',tab.id===state.active?'page':'false'); main.draggable=true;
      main.ondragstart=()=>{dragTab=tab.id;}; main.ondragover=e=>e.preventDefault(); main.ondrop=e=>{e.preventDefault();if(dragTab!==null)send('reorder_tab',{id:dragTab,before:tab.id});dragTab=null;};
      main.onauxclick=e=>{if(e.button===1){e.preventDefault();send('close_tab',{id:tab.id});}};
      row.append(main,button(tab.pinned?'Unpin tab':'Pin tab','Pin',()=>send('pin_tab',{id:tab.id}),'tab-action'),button('Close '+tab.title,'X',()=>send('close_tab',{id:tab.id}),'tab-action close-tab'));
      $(tab.pinned?'pinned-tabs':'tabs').append(row);
    }
  };
  const renderLibrary = () => {
    for(const [mode,id] of [['bookmarks','bookmarks-tab'],['history','history-tab'],['closedTabs','closed-tab']]){$(id).setAttribute('aria-selected',libraryMode===mode);$(id).tabIndex=libraryMode===mode?0:-1;}
    $('library-items').setAttribute('aria-labelledby',libraryMode==='bookmarks'?'bookmarks-tab':libraryMode==='history'?'history-tab':'closed-tab');
    $('library-items').replaceChildren();
    const query=$('library-search').value.trim().toLowerCase();
    const list=(state[libraryMode] || []).filter(p=>!query||(p.title+' '+p.url).toLowerCase().includes(query));
    if (!list.length) $('library-items').append(text('p',query?'No matching pages.':libraryMode==='bookmarks'?'No bookmarks yet.':libraryMode==='closedTabs'?'No recently closed tabs.':'No history yet.','empty-list'));
    for(const page of list){
      const row=document.createElement('div');row.className='library-item';
      const item=pageButton(page,'',()=>{closeDialog($('library-dialog'));if(libraryMode==='closedTabs')send('reopen_tab',{index:state.closedTabs.indexOf(page)});else navigate(page.url);});item.className='recent-item';item.style.border='0';
      row.append(item);
      if(libraryMode==='bookmarks')row.append(button('Remove bookmark','X',()=>send('remove_bookmark',{url:page.url}),'icon-button'));
      $('library-items').append(row);
    }
  };
  const showLibrary = mode => { libraryMode=mode;$('library-search').value='';renderLibrary();openDialog($('library-dialog'));$('library-search').focus(); };
  $('library').onclick=()=>showLibrary('bookmarks'); $('all-history').onclick=()=>showLibrary('history');
  $('bookmarks-tab').onclick=()=>{libraryMode='bookmarks';renderLibrary();}; $('history-tab').onclick=()=>{libraryMode='history';renderLibrary();};
  $('closed-tab').onclick=()=>{libraryMode='closedTabs';renderLibrary();};$('library-search').oninput=renderLibrary;
  document.querySelector('.library-tabs').onkeydown=e=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(e.key)){e.preventDefault();const tabs=['bookmarks-tab','history-tab','closed-tab'];const current=tabs.findIndex(id=>$(id).getAttribute('aria-selected')==='true');const index=e.key==='Home'?0:e.key==='End'?2:(current+(e.key==='ArrowRight'?1:2))%3;$(tabs[index]).click();$(tabs[index]).focus();}};
  const renderPalette = () => {
    const query=$('palette-search').value.trim().toLowerCase();$('palette-results').replaceChildren();
    const candidates=[...state.tabs.map(t=>({...t,type:'Tab'})),...state.bookmarks.map(p=>({...p,type:'Bookmark'})),...state.history.map(p=>({...p,type:'History'}))].filter(p=>!query||(p.title+' '+p.url).toLowerCase().includes(query)).slice(0,10);
    for(const page of candidates){const el=pageButton(page,'palette-item',()=>{closeDialog($('palette'));if(page.type==='Tab')send('switch_tab',{id:page.id});else navigate(page.url);});el.append(text('span',page.type,'item-type'));$('palette-results').append(el);}
  };
  $('palette-search').oninput=renderPalette;
  $('palette-form').onsubmit=e=>{e.preventDefault();const url=$('palette-search').value.trim();if(url){closeDialog($('palette'));navigate(url);}else $('palette-results button')?.click();};
  $('palette').addEventListener('keydown',e=>{const buttons=[...$('palette-results').querySelectorAll('button')];const i=buttons.indexOf(document.activeElement);if(e.key==='ArrowDown'){e.preventDefault();buttons[(i+1)%buttons.length]?.focus();}else if(e.key==='ArrowUp'){e.preventDefault();if(i<=0)$('palette-search').focus();else buttons[i-1].focus();}});
  const showPalette=()=>{$('palette-search').value='';renderPalette();openDialog($('palette'));$('palette-search').focus();};
  const shortcuts=e=>{
    const dialog=document.querySelector('dialog[open]');
    if(dialog){if(e.key==='Escape'){e.preventDefault();closeDialog(dialog);}return;}
    if(!(e.ctrlKey||e.metaKey)||e.altKey)return;
    const key=e.key.toLowerCase();
    if(key==='j'){e.preventDefault();showDownloads();return;}
    if(key==='t'&&e.shiftKey){e.preventDefault();send('reopen_tab');return;}
    if(key==='f'){e.preventDefault();showFind();return;}
    if(['+','=','-','0'].includes(key)){e.preventDefault();send('zoom',{delta:key==='-'?-0.1:key==='0'?0:0.1});return;}
    if(['l','k','t','w','r','d'].includes(key)){e.preventDefault();if(key==='l'){$('address').focus();$('address').select();}if(key==='k')showPalette();if(key==='t')send('new_tab');if(key==='w')send('close_tab',{id:state.active});if(key==='r')send('reload');if(key==='d')send('bookmark');}
    if(key==='tab'){e.preventDefault();const tabs=state.tabs.filter(t=>t.space===state.space);const i=tabs.findIndex(t=>t.id===state.active);if(tabs.length)send('switch_tab',{id:tabs[(i+(e.shiftKey?-1:1)+tabs.length)%tabs.length].id});}
  };
  document.addEventListener('keydown',shortcuts);
  window.volteia={
    focusAddress(){ $('address').focus();$('address').select(); },
    palette:showPalette,
    find:showFind,
    downloads:showDownloads,
    downloadUpdate(items){state.downloads=items;renderDownloads();},
    render(next){
      state=next;const tab=active();const home=!tab||tab.url==='volteia://newtab';
      state.settings||={assistant:true,memory_saver:true,show_recent:true};state.closedTabs||=[];state.protection||={};
      document.body.classList.toggle('find-open',!!state.findOpen);document.body.classList.toggle('split-open',!!state.split);
      $('find-bar').hidden=!state.findOpen;$('find-status').textContent=state.findResult===false?'No match':state.findResult===true?'Match found':'';
      $('agent-toggle').hidden=!state.settings.assistant;$('panel-toggle').hidden=!state.settings.assistant;
      $('recent-section').hidden=!state.settings.show_recent;
      $('restore-closed').hidden=!state.settings.show_recent||!state.closedTabs.length;$('restore-label').textContent=state.closedTabs.length?`Reopen ${state.closedTabs[0].title||'closed tab'}`:'Reopen closed tab';
      $('protection-button').classList.toggle('protection-on',!!state.protection.ready&&!!state.protection.enabled&&!state.protection.error);
      $('protection-button').setAttribute('aria-label',state.protection.error?'Protection needs attention':!state.protection.ready?'Protection starting':state.protection.enabled?'Protection on':'Protection off');
      if($('protection-dialog').open)renderProtection();if($('page-tools').open){$('zoom-reset').textContent=`${Math.round((state.zoom||1)*100)}%`;$('mute-page').textContent=tab?.muted?'Unmute tab':'Mute tab';}
      document.body.classList.toggle('agent-open',!!state.agentOpen);document.body.classList.toggle('loading',!!state.loading);
      $('agent-panel').hidden=!state.agentOpen;$('newtab-page').hidden=!home;$('page-placeholder').hidden=home;
      $('viewport').setAttribute('aria-label',home?'New tab':'Page canvas');
      if(document.activeElement!==$('address') || renderedTab!==state.active)$('address').value=home?'':tab.url;
      renderedTab=state.active;
      const paused=!home&&!state.protection.ready;
      $('page-title').textContent=paused?'Browsing is paused':tab?.title||'';$('page-origin').textContent=home?'':host(tab.url);
      $('page-pause').hidden=$('page-settings').hidden=!paused;
      $('page-pause').textContent=paused?state.protection.error||'Open Browser settings to check page protection.':'';
      $('agent-origin').textContent=home?'New tab':host(tab.url);
      $('back').disabled=!state.canBack;$('forward').disabled=!state.canForward;$('reload').disabled=home;
      $('bookmark').disabled=home;const saved=state.bookmarks.some(p=>p.url===tab?.url);$('bookmark').classList.toggle('selected',saved);$('bookmark').setAttribute('aria-pressed',saved);
      $('agent-toggle').setAttribute('aria-expanded',!!state.agentOpen);$('panel-toggle').setAttribute('aria-expanded',!!state.agentOpen);
      const spacesKey=JSON.stringify([state.spaces,state.space]);
      if(spacesKey!==renderedSpaces){renderedSpaces=spacesKey;$('space').replaceChildren(...state.spaces.map((name,i)=>{const option=document.createElement('option');option.value=i;option.textContent=name;option.selected=i===state.space;return option;}));}
      $('space-name').textContent=state.spaces[state.space]||'Personal';$('add-space').disabled=state.spaces.length>=6;
      const sleeping=state.memory?.sleeping||0;
      $('memory-status').textContent=!state.settings.memory_saver?'Memory saver off':sleeping?`Memory saver · ${sleeping} sleeping`:'Memory saver on';
      renderTabs();
      renderDownloads();
      const defaults=[{title:'Wikipedia',url:'https://www.wikipedia.org/',icon:'Globe'},{title:'Rust',url:'https://www.rust-lang.org/',icon:'Settings'},{title:'GitHub',url:'https://github.com/',icon:'Folder'},{title:'Docs.rs',url:'https://docs.rs/',icon:'Bookmark'}];
      const favorites=(state.bookmarks.length?state.bookmarks:defaults).slice(0,8);$('favorites-count').textContent=favorites.length;
      const favoritesKey=JSON.stringify(favorites);
      if(favoritesKey!==renderedFavorites){renderedFavorites=favoritesKey;$('favorites').replaceChildren(...favorites.map(p=>{const el=button(p.title,p.icon||'Bookmark',()=>navigate(p.url),'favorite');el.append(text('span',p.title));return el;}));}
      const recent=state.history.slice(0,4),recentKey=JSON.stringify(recent);
      if(recentKey!==renderedRecent){renderedRecent=recentKey;$('recent').replaceChildren(...recent.map(p=>pageButton(p,'recent-item',()=>navigate(p.url))));if(!recent.length)$('recent').append(text('p','Your next stop starts here.','empty-list'));}
      $('error').hidden=!state.error;$('error-text').textContent=state.error||'';
      if($('library-dialog').open)renderLibrary();
      $('model-name').textContent=state.model||'No provider';$('agent-status').textContent=state.agentStatus||'Ready';
      $('stop-agent').hidden=!state.agentRunning;$('send-task').disabled=!!state.agentRunning;$('task').disabled=!!state.agentRunning;
      $('agent-empty').hidden=state.messages.length>0||!!state.pending;
      const messageKey=JSON.stringify(state.messages);
      if(messageKey!==renderedMessages){renderedMessages=messageKey;$('messages').replaceChildren(...state.messages.map(m=>{const el=document.createElement('div');el.className='message '+m.role;el.append(text('div',m.role==='user'?'YOU':m.role==='error'?'TASK STOPPED':'VOLTEIA','message-role'),text('div',m.text,'message-text'));return el;}));$('agent-feed').scrollTop=$('agent-feed').scrollHeight;}
      $('approval').hidden=!state.pending;
      if(state.pending){$('approval-title').textContent=state.pending.source+' wants to '+state.pending.label;$('approval-origin').textContent=state.pending.origin;$('approval-detail').textContent=state.pending.detail;if(renderedApproval!==String(state.pending.id)){renderedApproval=String(state.pending.id);$('agent-feed').scrollTop=$('agent-feed').scrollHeight;$('deny').focus();}}
    }
  };
  $('today').textContent=new Date().toLocaleDateString(undefined,{weekday:'long',month:'long',day:'numeric'});
  send('ready');
})();
