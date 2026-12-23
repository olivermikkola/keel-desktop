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

const step = (page, label, text) => `<li><button type="button" class="btn btn-sm" data-page="${escapeHtml(page)}">${label}</button><span>${text}</span></li>`;

const ACCOUNTS = {
  github: {
    title: "GitHub",
    reads: "your issues, pull requests and check results",
    leaving: "Keel deletes its key. Jobs that read GitHub stop working. To end the key itself, delete it on GitHub too.",
    steps: `
      ${step(GITHUB_KEY_PAGE, "Open GitHub’s key page", "Reading is already chosen. Under “Repository access”, pick the repositories, then press “Generate token”.")}
      <li><label for="github-key">Paste the key here. It stays on this computer.</label>
        <form class="row"><input id="github-key" class="input mono grow" type="password" autocomplete="off" spellcheck="false" placeholder="github_pat_…" /><button type="submit" class="btn btn-primary btn-sm">Connect</button></form></li>`,
    missing: "Paste the key first.",
    answer: (form) => form.querySelector("input").value.trim(),
    connect: (invoke, key) => invoke("connect_github", { key }),
  },
  gmail: {
    title: "Gmail",
    reads: "your mail",
    leaving: "Keel ends the permission at Google and deletes its key. Jobs that read your mail stop working.",
    steps: `
      ${step("https://console.cloud.google.com/auth/overview/personal", "Open Google’s app page", "Google calls this Personal mode: only you can use it. Choose “Desktop app”, press “Continue”, then “Download JSON”.")}
      ${step("https://console.cloud.google.com/apis/library/gmail.googleapis.com", "Turn on the Gmail API", "Check that the same project is chosen at the top, then press “Enable”.")}
      <li><label for="gmail-file">Choose the file you downloaded, then sign in on Google’s page. Everything stays on this computer.</label>
        <form class="row"><input id="gmail-file" class="input grow" type="file" accept=".json,application/json" /><button type="submit" class="btn btn-primary btn-sm">Sign in</button></form></li>`,
    missing: "Choose the file from Google first.",
    waiting: "Finish the sign-in in your browser. Keel waits for five minutes.",
    answer: async (form) => (await form.querySelector("input").files[0]?.text()) || "",
    connect: (invoke, clientFile) => invoke("connect_gmail", { clientFile }),
  },
};

export function accountCardHtml(id, name) {
  const { title, reads, steps } = ACCOUNTS[id];
  const intro = name ? `Keelbot can read ${reads}. It cannot change or send anything.` : `Let Keelbot read ${reads}. It cannot change or send anything.`;
  return `
    <div class="row">
      <strong class="grow">${title}</strong>
      <span class="status-dot ${name ? "ready" : ""}"></span>
      ${name ? `<span class="muted">${escapeHtml(name)} · reading only</span><button type="button" class="btn btn-ghost btn-sm" data-disconnect>Disconnect</button>` : ""}
    </div>
    <p class="muted">${intro}</p>
    ${name ? "" : `<ol class="account-steps">${steps}</ol><p class="account-note muted" role="status"></p><p class="keelbot-form-error" role="alert"></p>`}`;
}

/** Fills the account cards on the Connectors page. */
export async function renderAccounts({ invoke, confirmAction, cards, toast }) {
  function show(id, accounts) {
    const card = cards[id];
    const account = ACCOUNTS[id];
    card.innerHTML = accountCardHtml(id, accounts.find((item) => item.account === id)?.name || null);
    card.querySelectorAll("[data-page]").forEach((node) => {
      node.onclick = () => invoke("open_external_link", { url: node.dataset.page }).catch((error) => toast(String(error)));
    });
    const leave = card.querySelector("[data-disconnect]");
    if (leave) leave.onclick = () => confirmAction(`Disconnect ${account.title}?`, account.leaving, "Disconnect", () => {
      leave.disabled = true;
      invoke("disconnect_account", { account: id }).then((next) => show(id, next)).catch((error) => { toast(String(error)); leave.disabled = false; });
    });
    const form = card.querySelector("form");
    if (!form) return;
    form.onsubmit = async (event) => {
      event.preventDefault();
      const button = form.querySelector("[type=submit]");
      const problem = card.querySelector(".keelbot-form-error");
      const note = card.querySelector(".account-note");
      problem.textContent = "";
      button.disabled = true;
      try {
        const answer = await account.answer(form);
        if (!answer) throw account.missing;
        note.textContent = account.waiting || "";
        show(id, await account.connect(invoke, answer));
      } catch (error) {
        note.textContent = "";
        problem.textContent = String(error);
        button.disabled = false;
      }
    };
  }
  try {
    const accounts = await invoke("list_accounts");
    for (const id of Object.keys(cards)) show(id, accounts);
  } catch (error) { toast(String(error)); }
}
