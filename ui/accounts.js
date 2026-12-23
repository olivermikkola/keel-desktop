import { escapeHtml } from "./markdown.js";

/** GitHub's own page for a new key, with only reading ticked. */
export const GITHUB_KEY_PAGE = `https://github.com/settings/personal-access-tokens/new?${new URLSearchParams({
  name: "Keelbot (reading only)",
  description: "Lets Keelbot on my computer read issues, pull requests and check results.",
  expires_in: "90",
  issues: "read",
  pull_requests: "read",
  actions: "read",
})}`;

export function githubCardHtml(name) {
  const body = name
    ? `<p class="muted">Keelbot can read the issues, pull requests and check results that your key reaches. It cannot change anything.</p>`
    : `
      <p class="muted">Let Keelbot read your issues, pull requests and check results. It cannot change anything.</p>
      <ol class="account-steps">
        <li><button type="button" class="btn btn-sm" id="github-key-page">Open GitHub’s key page</button><span>Reading is already chosen. Under “Repository access”, pick the repositories, then press “Generate token”.</span></li>
        <li><label for="github-key">Paste the key here. It stays on this computer.</label>
          <form class="row" id="github-form"><input id="github-key" class="input mono grow" type="password" autocomplete="off" spellcheck="false" placeholder="github_pat_…" /><button type="submit" class="btn btn-primary btn-sm">Connect</button></form></li>
      </ol>
      <p class="keelbot-form-error" id="github-error" role="alert"></p>`;
  return `
    <div class="row">
      <strong class="grow">GitHub</strong>
      <span class="status-dot ${name ? "ready" : ""}"></span>
      ${name ? `<span class="muted">${escapeHtml(name)} · reading only</span><button type="button" class="btn btn-ghost btn-sm" id="github-disconnect">Disconnect</button>` : ""}
    </div>${body}`;
}

/** Fills the GitHub card on the Connectors page. */
export async function renderAccounts({ invoke, card, toast }) {
  const show = (accounts) => {
    card.innerHTML = githubCardHtml(accounts.find((item) => item.account === "github")?.name || null);
    const on = (id, handler) => { const node = card.querySelector(id); if (node) node.onclick = handler; };
    on("#github-key-page", () => invoke("open_external_link", { url: GITHUB_KEY_PAGE }).catch((error) => toast(String(error))));
    on("#github-disconnect", () => {
      if (!window.confirm("Disconnect GitHub? Keel deletes its key. Jobs that read GitHub stop working. To end the key itself, delete it on GitHub too.")) return;
      invoke("disconnect_account", { account: "github" }).then(show).catch((error) => toast(String(error)));
    });
    const form = card.querySelector("#github-form");
    if (!form) return;
    form.onsubmit = async (event) => {
      event.preventDefault();
      const field = form.querySelector("#github-key");
      const button = form.querySelector("[type=submit]");
      const problem = card.querySelector("#github-error");
      problem.textContent = "";
      if (!field.value.trim()) { problem.textContent = "Paste the key first."; return; }
      button.disabled = true;
      try { show(await invoke("connect_github", { key: field.value })); }
      catch (error) { problem.textContent = String(error); button.disabled = false; }
    };
  };
  try { show(await invoke("list_accounts")); } catch (error) { toast(String(error)); }
}
