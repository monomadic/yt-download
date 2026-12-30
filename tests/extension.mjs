// Run the extension's service worker against a fake chrome API.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('../extension/background.js', import.meta.url), 'utf8');
const JAR = 'local.cookie_jar', QUEUE = 'app.ytdownload.bridge';

function load({stored = {}, cookies = [{name:'fixture', value:'only'}], jar = {ok:true, count:1}} = {}) {
  const calls = [], queries = [], badges = [], on = {};
  const event = name => ({addListener: f => { on[name] = f; }});
  const chrome = {
    runtime: {id:'self', onInstalled:event('installed'), onMessage:event('message'),
      sendNativeMessage: async (host, message) => {
        calls.push([host, message]);
        if (host === QUEUE) return {status:'queued', message:'Queued'};
        if (jar instanceof Error) throw jar;
        return jar;
      }},
    contextMenus: {create() {}, onClicked:event('menu')},
    storage: {local: {get: async () => stored}},
    cookies: {
      getAllCookieStores: async () => [{id:'0', tabIds:[1]}, {id:'1', tabIds:[2]}],
      getAll: async query => { queries.push(query); return cookies; }},
    action: {setBadgeText: async b => badges.push(b.text), setTitle: async () => {}},
  };
  vm.runInNewContext(source, {chrome, URL, Set, Error});
  const send = (url, tabId = 1) => new Promise(reply =>
    assert.equal(on.message({action:'send', url, title:'T', tabId}, {id:'self'}, reply), true));
  return {on, send, calls, queries, badges, hosts: () => calls.map(c => c[0])};
}
const plain = value => JSON.parse(JSON.stringify(value));

let x = load();
assert.equal((await x.send('https://www.example.co.uk/watch')).status, 'queued');
assert.deepEqual(x.hosts(), [JAR, QUEUE], 'cookies must be saved before the page is queued');
assert.equal(x.calls[0][1].domain, 'example.co.uk');
assert.equal(x.calls[1][1].profile, 'configured-jar');
assert.ok(!('cookies' in x.calls[1][1]), 'the queue must never receive cookies');

await x.send('https://m.example.com/v', 2);
assert.deepEqual(plain(x.queries.at(-1)), {domain:'example.com', storeId:'1'}, 'use the private window store');

x = load({stored:{profile:null}});
await x.send('https://example.com/v');
assert.deepEqual(x.hosts(), [JAR, QUEUE], 'the old unset value must use the jar');

for (const profile of ['off', 'brave:Default']) {
  x = load({stored:{profile}});
  await x.send('https://example.com/v');
  assert.deepEqual(x.hosts(), [QUEUE]);
  assert.equal(x.queries.length, 0, 'other modes must not read cookies');
  assert.equal(x.calls[0][1].profile, profile);
}

x = load({cookies:[]});
assert.equal((await x.send('https://example.com/v')).status, 'queued');
assert.deepEqual(x.hosts(), [QUEUE]);

for (const jar of [{ok:false, error:'x'}, new Error('host missing')]) {
  x = load({jar});
  assert.equal((await x.send('https://example.com/v')).status, 'error');
  assert.deepEqual(x.hosts(), [JAR], 'a failed copy must not queue the page');
}
x = load();
assert.equal((await x.send('https://example.com/v', 99)).status, 'error');
assert.equal(x.calls.length, 0, 'an unknown tab must not fall back to another store');

x = load();
await x.on.menu({linkUrl:'https://cdn.other.org/a', pageUrl:'https://example.com/'}, {id:1, title:'Page'});
assert.equal(x.calls[0][1].domain, 'other.org');
assert.equal(x.calls[1][1].url, 'https://cdn.other.org/a');
assert.deepEqual(x.badges, ['OK']);
console.log('PASS cookies copied then queued, private store, opt-out, failures and context menu');
