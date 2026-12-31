import http from 'node:http';
import assert from 'node:assert/strict';

let completions = 0;
const server = http.createServer(async (req, res) => {
  if (req.url === '/health') {
    res.setHeader('Content-Type', 'application/json');
    res.end(JSON.stringify({name:'Volteia integration fixture', completions}));
  } else if (req.url === '/v1/chat/completions' && req.method === 'POST') {
    const chunks = [];
    let length = 0;
    for await (const chunk of req) { length += chunk.length; if (length > 128*1024) { res.writeHead(413).end(); return; } chunks.push(chunk); }
    const body = JSON.parse(Buffer.concat(chunks).toString());
    assert.equal(body.model, 'volteia-test');
    const tools = new Set(body.tools.map(tool => tool.function.name));
    for (const name of ['browser_read','browser_switch_tab','browser_select','browser_scroll','browser_wait','browser_close_tab']) assert.ok(tools.has(name), `Missing agent tool: ${name}`);
    completions++;
    const observation = body.messages.findLast(message => message.role === 'tool');
    let message;
    if (!observation) {
      message = {role:'assistant',content:null,tool_calls:[{id:'read-fixture',type:'function',function:{name:'browser_read',arguments:'{}'}}]};
    } else {
      const page = JSON.parse(observation.content);
      assert.ok(page.text.includes('Volteia runtime fixture'));
      assert.ok(!page.text.includes('hidden-fixture-text'));
      message = {role:'assistant',content:`Verified the active page: ${page.title}. The page contains an editable note and a counter. Source: ${page.url}`};
    }
    res.setHeader('Content-Type','application/json');
    res.end(JSON.stringify({choices:[{message}]}));
  } else if (req.url === '/favicon.ico') {
    res.writeHead(204).end();
  } else {
    const second = req.url === '/second';
    res.setHeader('Content-Type','text/html; charset=utf-8');
    res.end(`<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${second?'Second page':'Volteia runtime fixture'}</title><style>body{font:18px system-ui;max-width:680px;margin:70px auto;line-height:1.7;padding:25px;color:#26343a;background:#f5f4ef}h1{font-size:34px}button,input{font:inherit;padding:10px 15px;margin:8px 0}label{display:block}a{color:#216153}</style></head><body><h1>${second?'Second page':'Volteia runtime fixture'}</h1><p>This local page verifies human navigation and real agent actions.</p><label for="note">A note</label><input id="note" type="text" placeholder="Write a note"><p id="note-result">No note yet.</p><button id="counter">Increment counter</button><p id="count">Counter: 0</p><a href="${second?'/':'/second'}">${second?'First page':'Second page'}</a><p style="display:none">hidden-fixture-text</p><input type="hidden" value="hidden-fixture-value"><script>let count=0;document.getElementById('counter').onclick=()=>document.getElementById('count').textContent='Counter: '+(++count);document.getElementById('note').oninput=e=>document.getElementById('note-result').textContent='Note: '+e.target.value;</script></body></html>`);
  }
});
server.listen(8765,'127.0.0.1',() => console.log('Volteia fixture READY http://127.0.0.1:8765'));
