<script lang="ts">
  /** Launch settings, interface language, local history sources, and the DayZ installation. */
  import { onMount } from "svelte";
  import { api, message, type Settings } from "../lib/api";
  import { live } from "../lib/status.svelte";
  import { dzsaHistory } from "../lib/dzsa.svelte";
  import { i18n, languages, setLocale, t, type Locale } from "../lib/i18n.svelte";
  import Button from "./Button.svelte";

  let s = $state<Settings>({ name: "", params: "" });
  let note = $state("");
  let saving = $state(false);

  onMount(() => {
    api.getSettings().then((x) => (s = x)).catch((e) => (note = message(e)));
    void dzsaHistory.refresh();
  });

  async function save() {
    saving = true;
    try { await api.setSettings($state.snapshot(s)); note = t("Saved."); } catch (e) { note = message(e); } finally { saving = false; }
  }
</script>

<div class="view">
  <form class="inner" onsubmit={(e) => { e.preventDefault(); save(); }}>
    <h2 class="plate">{t("Language")}</h2>
    <label>{t("Interface language")}
      <select class="field" value={i18n.locale} onchange={(e) => setLocale(e.currentTarget.value as Locale)}>
        {#each languages as language (language.value)}
          <option value={language.value}>{language.label}</option>
        {/each}
      </select>
    </label>

    <h2 class="plate">{t("Launch")}</h2>
    <label>{t("In-game name")} <span class="note">{t("(empty keeps DayZ's own)")}</span>
      <input class="field" bind:value={s.name} maxlength="40" autocomplete="off" />
    </label>
    <label>{t("More launch parameters")} <span class="note">{t("e.g.")} <code>-nosplash -skipIntro -world=empty</code></span>
      <input class="field" bind:value={s.params} autocomplete="off" spellcheck="false" />
    </label>
    <div class="buttons"><Button primary type="submit" loading={saving}>{t("Save")}</Button>{#if note}<span class="note">{note}</span>{/if}</div>

    <h2 class="plate">{t("Server history")}</h2>
    {#if dzsaHistory.loading}
      <p class="note">{t("Loading DZSA data…")}</p>
    {:else if dzsaHistory.data.installed}
      <p class="note">{t("DZSA was detected: {recent} recent joins and {favorites} favourites. Their mods are included in cleanup protection.", { recent: dzsaHistory.data.recentCount, favorites: dzsaHistory.data.favoriteCount })}</p>
    {:else}
      <p class="note">{t("DZSA was not detected. Zatlas will use its own join history only.")}</p>
    {/if}

    <h2 class="plate">{t("This PC")}</h2>
    <dl>
      <dt>DayZ</dt><dd>{live.now?.dayzDir ?? t("not found")}</dd>
      <dt>{t("Version")}</dt><dd>{live.now?.dayzVersion ?? "–"}</dd>
      <dt>{t("Mod links")}</dt><dd>{live.now?.dayzDir ? live.now.dayzDir + "\\!zatlas" : "–"}</dd>
    </dl>
    <p class="note">{t("Joining links each server's mods from Steam's Workshop folder into")} <code>!zatlas</code> {t("and starts DayZ with them. Nothing is copied, and the links can be deleted at any time.")}</p>
    <p class="note">{t("Zatlas connects to Steam as DayZ only while it downloads mods for a join and while the Friends tab is open; Steam then shows you as playing DayZ.")}</p>
  </form>
</div>

<style>
  .view { height: 100%; overflow: auto; }
  .inner { max-width: 640px; margin: 0 auto; padding: var(--s-6) var(--s-5); display: flex; flex-direction: column; gap: var(--s-4); }
  h2.plate { font-size: var(--t-label); margin-top: var(--s-3); }
  label { display: grid; gap: var(--s-2); font-weight: 700; font-size: var(--t-body-small); }
  .buttons { display: flex; gap: var(--s-4); align-items: center; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: var(--s-2) var(--s-5); margin: 0; font-size: var(--t-body-small); }
  dt { color: var(--muted); }
  dd { margin: 0; overflow-wrap: anywhere; }
  code { font: var(--t-code) var(--f-mono); }
</style>
