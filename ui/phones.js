/** Settings → Phone & Xbox: every paired phone, and what it may do. */
import { escapeHtml } from "./markdown.js";
import { formatRelativeTime } from "./state.js";

/** "Paired 3d ago · used 5m ago" */
export function phoneSummary(phone, nowSecs = Math.floor(Date.now() / 1000)) {
  const ago = (when) => {
    const age = formatRelativeTime(when, nowSecs);
    return age === "now" ? "just now" : `${age} ago`;
  };
  const used = phone.last_seen ? `used ${ago(phone.last_seen)}` : "not used yet";
  if (phone.shared) return `These phones share one old code · ${used}`;
  return `Paired ${ago(phone.added_at)} · ${used}`;
}

export function phonesHtml(phones, commandsAvailable) {
  if (!phones.length) return "";
  const rows = phones.map((phone) => {
    const id = escapeHtml(phone.id);
    const name = escapeHtml(phone.name);
    const commands = phone.shared
      ? `<p class="muted" style="margin:4px 0 0">To let a phone run commands, scan the QR code with it again. Then remove this line.</p>`
      : commandsAvailable
        ? `<label class="row" style="gap:8px;margin-top:4px"><input type="checkbox" data-phone-commands="${id}" ${phone.may_run_commands ? "checked" : ""} /> May run commands on this computer. It asks you each time.</label>`
        : "";
    return `<div data-phone="${id}" style="padding:10px 0;border-top:1px solid var(--border)">
      <div class="row" style="gap:8px;align-items:center">
        <input class="input grow" data-phone-name="${id}" aria-label="Name of this phone" maxlength="40" value="${name}" />
        <button type="button" class="btn btn-ghost btn-sm" data-phone-remove="${id}" aria-label="Remove ${name}">Remove</button>
      </div>
      <p class="muted" style="margin:4px 0 0" data-phone-summary>${escapeHtml(phoneSummary(phone))}</p>
      ${commands}
    </div>`;
  });
  return `<div style="margin-top:12px"><strong>Paired phones</strong>${rows.join("")}</div>`;
}

export function bindPhones(root, { invoke, toast, refresh }) {
  const change = async (command, args, done) => {
    try {
      await invoke(command, args);
      if (done) toast(done);
    } catch (err) {
      toast(String(err));
    }
    await refresh();
  };
  root.querySelectorAll("[data-phone-name]").forEach((input) => {
    input.onchange = () => change("rename_phone", { id: input.dataset.phoneName, name: input.value });
  });
  root.querySelectorAll("[data-phone-commands]").forEach((box) => {
    box.onchange = () =>
      change("set_phone_commands", { id: box.dataset.phoneCommands, allowed: box.checked });
  });
  root.querySelectorAll("[data-phone-remove]").forEach((button) => {
    button.onclick = () => {
      if (!button.dataset.sure) {
        button.dataset.sure = "yes";
        button.textContent = "Click again to remove";
        return;
      }
      change("remove_phone", { id: button.dataset.phoneRemove }, "Removed. That phone can no longer connect.");
    };
  });
}
