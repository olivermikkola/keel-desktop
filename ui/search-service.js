const OWN_KEY = {
  brave: { name: "Brave", page: "https://api-dashboard.search.brave.com/app/keys" },
  exa: { name: "Exa", page: "https://dashboard.exa.ai/api-keys" },
  tavily: { name: "Tavily", page: "https://app.tavily.com/home" },
};

const pageButton = (page, label) => `<button type="button" class="btn btn-sm" data-page="${page}">${label}</button>`;

function keyCardHtml(status, text, ready) {
  return `
    <div class="row">
      <strong class="grow">Web search</strong>
      <span class="status-dot ${ready ? "ready" : ""}"></span>
      <span class="muted">${status}</span>
      <button type="button" class="btn btn-ghost btn-sm" data-remove-key>Remove key</button>
    </div>
    <p class="muted">${text}</p>`;
}

function searchCardHtml(service) {
  const own = OWN_KEY[service]?.name;
  if (own) return keyCardHtml(`${own} · your key`, `Keel asks you before it searches. What it searches for goes to ${own} with your key, and nowhere else.`, true);
  return `
    <div class="row">
      <strong class="grow">Web search</strong>
      <span class="status-dot ready"></span>
      <span class="muted">On · free</span>
    </div>
    <p class="muted">Keel asks you before it searches. No account or key is needed. What it searches for goes to Exa, a search company in the US. If Exa does not answer, it goes to Tavily, and last to DuckDuckGo. Exa and Tavily may use it to improve their services, and Exa to train its models. Your chat and files are not sent.</p>
    <p class="row">${pageButton("https://exa.ai/privacy-policy", "Exa’s privacy page")}${pageButton("https://www.tavily.com/privacy", "Tavily’s privacy page")}</p>
    <details>
      <summary class="import-gguf-toggle">Use your own search key instead (optional)</summary>
      <form>
        <ol class="account-steps">
          <li><label for="search-key-service">Choose the company. Searches then go only there.</label>
            <div class="row"><select id="search-key-service" class="select-field">${Object.entries(OWN_KEY).map(([id, { name }]) => `<option value="${id}">${name}</option>`).join("")}</select><button type="button" class="btn btn-sm" style="white-space:nowrap" data-key-page></button></div></li>
          <li><label for="search-key">Paste the key here. It stays on this computer. Keel tries it with one search.</label>
            <div class="row"><input id="search-key" class="input mono grow" type="password" autocomplete="off" spellcheck="false" /><button type="submit" class="btn btn-primary btn-sm">Use this key</button></div></li>
        </ol>
      </form>
      <p class="keelbot-form-error" role="alert"></p>
    </details>`;
}

/** Fills the web search card on the Connectors page. */
export async function renderSearchService({ invoke, confirmAction, card, toast }) {
  const open = (url) => invoke("open_external_link", { url }).catch((error) => toast(String(error)));
  const show = (service) => fill(searchCardHtml(service));
  function fill(html) {
    card.innerHTML = html;
    card.querySelectorAll("[data-page]").forEach((node) => { node.onclick = () => open(node.dataset.page); });
    const remove = card.querySelector("[data-remove-key]");
    if (remove) remove.onclick = () => confirmAction("Remove the search key?", "Keel deletes the key. Searches use the free services again.", "Remove key", () => {
      remove.disabled = true;
      invoke("remove_search_key").then(show).catch((error) => { toast(String(error)); remove.disabled = false; });
    });
    const form = card.querySelector("form");
    if (!form) return;
    const choice = form.querySelector("select");
    const keyPage = form.querySelector("[data-key-page]");
    choice.onchange = () => { keyPage.textContent = `Open ${OWN_KEY[choice.value].name}’s key page`; };
    choice.onchange();
    keyPage.onclick = () => open(OWN_KEY[choice.value].page);
    form.onsubmit = async (event) => {
      event.preventDefault();
      const button = form.querySelector("[type=submit]");
      const problem = card.querySelector(".keelbot-form-error");
      problem.textContent = "";
      button.disabled = true;
      try {
        show(await invoke("save_search_key", { service: choice.value, key: form.querySelector("input").value }));
      } catch (error) {
        problem.textContent = String(error);
        button.disabled = false;
      }
    };
  }
  try { show(await invoke("get_search_service")); }
  catch { fill(keyCardHtml("Not working", "Keel cannot read the saved search key, so web search is off. Remove the key to use the free services.", false)); }
}
