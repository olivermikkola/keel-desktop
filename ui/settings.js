/** Settings is split into sections so each screen answers one question. */
export const SETTINGS_SECTIONS = [
  { id: "general", label: "General" },
  { id: "appearance", label: "Appearance" },
  { id: "ai", label: "Your AI" },
  { id: "voice", label: "Voice" },
  { id: "devices", label: "Phone & Xbox" },
  { id: "code", label: "Code" },
];

/**
 * Build the section list and one panel per section inside `body`.
 * Returns the panels by id and `show(id)`.
 */
export function mountSettingsSections(body, initial = "general") {
  body.innerHTML = `
    <div class="settings-nav" role="tablist" aria-label="Settings sections" aria-orientation="vertical">
      ${SETTINGS_SECTIONS.map(
        ({ id, label }) =>
          `<button type="button" role="tab" id="settings-tab-${id}" class="settings-tab" data-settings-tab="${id}" aria-controls="settings-panel-${id}">${label}</button>`,
      ).join("")}
    </div>
    <div class="settings-panels">
      ${SETTINGS_SECTIONS.map(
        ({ id }) =>
          `<section role="tabpanel" id="settings-panel-${id}" class="settings-panel hidden" aria-labelledby="settings-tab-${id}"></section>`,
      ).join("")}
    </div>`;
  const tabs = [...body.querySelectorAll("[data-settings-tab]")];
  const panels = Object.fromEntries(
    SETTINGS_SECTIONS.map(({ id }) => [id, body.querySelector(`#settings-panel-${id}`)]),
  );
  const show = (id) => {
    const target = panels[id] ? id : "general";
    for (const tab of tabs) {
      const active = tab.dataset.settingsTab === target;
      tab.classList.toggle("active", active);
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
    }
    for (const [key, panel] of Object.entries(panels)) panel.classList.toggle("hidden", key !== target);
    body.querySelector(".settings-panels").scrollTop = 0;
  };
  tabs.forEach((tab, index) => {
    tab.onclick = () => show(tab.dataset.settingsTab);
    tab.onkeydown = (event) => {
      const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[event.key];
      if (!step) return;
      event.preventDefault();
      const next = tabs[(index + step + tabs.length) % tabs.length];
      show(next.dataset.settingsTab);
      next.focus();
    };
  });
  show(initial);
  return { panels, show };
}

/**
 * Save shortly after the last change, and never lose the last one: `flush()`
 * saves right away when Settings closes. `collect` runs at once, while the
 * fields still exist; the saves themselves run one at a time, in order.
 */
export function createAutosave(collect, save, delay = 500) {
  let timer = null;
  let running = Promise.resolve();
  const run = () => {
    timer = null;
    const value = collect();
    const next = () => save(value);
    running = running.then(next, next);
    return running;
  };
  return {
    schedule() {
      clearTimeout(timer);
      timer = setTimeout(run, delay);
    },
    flush() {
      if (timer === null) return running;
      clearTimeout(timer);
      return run();
    },
  };
}
