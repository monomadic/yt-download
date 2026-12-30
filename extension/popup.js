const el = id => document.getElementById(id);
const browser = el('browser'), profile = el('profile'), button = el('send');
async function init() {
  const [tab] = await chrome.tabs.query({active:true,currentWindow:true});
  let url;
  try { url = new URL(tab.url); } catch {}
  if (!url || !['https:','http:'].includes(url.protocol) || url.username || url.password) {
    el('title').textContent = 'Open a video page first.';
    return;
  }
  el('title').textContent = tab.title || url.hostname;
  el('site').textContent = url.hostname;
  const {profile:saved = 'configured-jar'} = await chrome.storage.local.get('profile');
  if (saved) [browser.value, profile.value = 'Default'] = saved.split(':');
  function refresh() {
    const jar = browser.value === 'configured-jar';
    profile.hidden = !browser.value || jar;
    button.disabled = !profile.hidden && !/^(Default|Profile [1-9][0-9]{0,4})$/.test(profile.value);
    el('note').textContent = jar ? 'Copies this site’s cookies to your jar, then sends the page.' : browser.value
      ? 'yt-dlp reads this profile locally for future sends. Use its folder name, e.g. Default or Profile 2.'
      : 'Use cookies only for sites that require sign-in.';
  }
  browser.onchange = profile.oninput = async () => {
    refresh();
    await chrome.storage.local.set({profile:browser.value === "configured-jar" ? browser.value : browser.value && !button.disabled ? browser.value + ':' + profile.value : null});
  };
  refresh();
  button.onclick = async () => {
    button.disabled = true;
    const result = await chrome.runtime.sendMessage({action:'send',url:url.href,title:tab.title || '',tabId:tab.id});
    el('status').textContent = result.message;
    if (result.status === 'error') refresh();
  };
}
init();
