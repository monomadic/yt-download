const host = 'app.ytdownload.bridge';
const jarHost = 'local.cookie_jar';
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({id:'send', title:'Send to yt-download', contexts:['link','page','video'], documentUrlPatterns:['http://*/*','https://*/*']});
});

// Second-level labels in common public suffixes such as example.co.uk.
const suffixes = new Set(['co','com','org','net','ac','gov','edu','ne','or']);
function baseDomain(name) {
  if (/^[\d.]+$/.test(name) || name.includes(':')) return name;
  const labels = name.split('.');
  const keep = labels.at(-1).length === 2 && suffixes.has(labels.at(-2)) ? 3 : 2;
  return labels.slice(-keep).join('.');
}

// Refresh this site's entries in the jar yt-dlp reads. The Cookie Jar native
// host stays the only writer and leaves every other site's cookies alone.
async function copyCookies(url, tabId) {
  const domain = baseDomain(new URL(url).hostname);
  // Private windows have a separate store. Use the one behind the clicked tab.
  const stores = await chrome.cookies.getAllCookieStores();
  const store = stores.find(s => s.tabIds.includes(tabId));
  if (!store) throw new Error('No cookie store for this tab');
  const cookies = await chrome.cookies.getAll({domain, storeId:store.id});
  // Public pages may have none. Keep whatever the jar already holds.
  if (!cookies.length) return;
  const reply = await chrome.runtime.sendNativeMessage(jarHost, {domain, cookies});
  if (!reply?.ok) throw new Error('Cookie Jar did not save the cookies');
}

async function send(url, title, tabId) {
  // Versions before 0.3 stored null for "no choice made" as well as Off.
  const profile = (await chrome.storage.local.get('profile')).profile ?? 'configured-jar';
  if (profile === 'configured-jar') {
    try {
      await copyCookies(url, tabId);
    } catch {
      return {status:'error', message:'Could not copy cookies, so nothing was sent. Check the Cookie Jar helper or turn cookies off.'};
    }
  }
  try {
    return await chrome.runtime.sendNativeMessage(host, {url, title, profile});
  } catch {
    return {status:'error', message:'Run Set up browser in yt-download, then try again.'};
  }
}

chrome.runtime.onMessage.addListener((request, sender, reply) => {
  if (sender.id !== chrome.runtime.id || request.action !== 'send') return;
  send(request.url, request.title, request.tabId).then(reply);
  return true;
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  const url = info.linkUrl || info.srcUrl || info.pageUrl;
  const result = await send(url, info.linkUrl || info.srcUrl ? '' : tab.title, tab.id);
  const tabId = tab.id;
  await chrome.action.setBadgeText({tabId, text:({queued:'OK',duplicate:'DUP'})[result.status] || '!'});
  await chrome.action.setTitle({tabId,title:result.message});
});
