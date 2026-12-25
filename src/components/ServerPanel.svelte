<script lang="ts">
  /**
   * One server: its player count (pressed, it asks the server again), the facts, Join, the favourite star, a link to it on zatlas.app, what its owner wrote about it (with
   * links that open in the browser), its player count over the last day or
   * week (from zatlas.app's servers API, as on the site's server panel), and its mods with what this PC has:
   * downloaded, out of date, or still to download (and how big). The row's data shows at once while the rest loads.
   */
  import { openUrl } from "@tauri-apps/plugin-opener";
  import {
    api, message, type ModState, type ServerCleanupPlan, type ServerCleanupResult, type ServerDetail, type ServerItem
  } from "../lib/api";
  import { favourites } from "../lib/favourites.svelte";
  import { history } from "../lib/history.svelte";
  import { dzsaHistory } from "../lib/dzsa.svelte";
  import { workshopOverrides } from "../lib/workshop.svelte";
  import { chart, countAt } from "../lib/chart";
  import { counts as liveCounts } from "../lib/counts.svelte";
  import { bytes, DOUBT, FAKE_NOTE, mapName, pingTone, sameVersion } from "../lib/format";
  import { joining } from "../lib/joining.svelte";
  import { linkify } from "../lib/links";
  import { pings } from "../lib/ping.svelte";
  import { inviteLink } from "../lib/serverMenu";
  import { live } from "../lib/status.svelte";
  import Button from "./Button.svelte";
  import { t } from "../lib/i18n.svelte";

  let { id, summary, onclose }: { id: string; summary?: ServerItem; onclose: () => void } = $props();

  let detail = $state.raw<ServerDetail | null>(null);
  let states = $state.raw<Map<number, ModState> | null>(null);
  let modListVerified = $state(false);
  let modListError = $state("");
  let error = $state("");
  let copied = $state(false);
  let invited = $state(false);
  let cleanupPlan = $state<ServerCleanupPlan | null>(null);
  let cleanupResult = $state<ServerCleanupResult | null>(null);
  let cleanupError = $state("");
  let loadingCleanup = $state(false);
  let cleaning = $state(false);
  let hours = $state(24);
  /** the pointer's place on the chart, 0 to 1 */
  let hover = $state<number | null>(null);
  const W = 360, H = 90;

  $effect(() => {
    let current = true;
    error = "";
    modListVerified = false;
    modListError = "";
    api.server(id, hours)
      .then(async (d) => {
        if (!current) return;
        detail = d;
        if (!d.server.queryPort) {
          modListError = "The server's query port is unknown; its live mod list cannot be verified.";
          states = null;
          return;
        }
        try {
          const mods = await api.serverMods(d.server.ip, d.server.queryPort);
          if (!current) return;
          detail = { ...d, mods };
          modListVerified = true;
          if (mods.length) {
            const local = await api.modStates(mods.map((m) => m.id));
            if (!current) return;
            states = new Map(local.map((x) => [x.id, { ...x, subscribed: x.subscribed && !workshopOverrides.isUnsubscribed(x.id) }]));
          } else {
            states = [];
          }
        } catch (e) {
          if (!current) return;
          modListError = message(e);
          states = null;
        }
      })
      .catch((e) => { if (current) error = message(e); });
    return () => { current = false; };
  });

  const now = $derived(detail ? Math.max(Date.now(), detail.history.at(-1)?.t ?? 0) : Date.now());
  const from = $derived(now - hours * 3_600_000);
  const line = $derived(detail?.server ? chart(detail.history, from, now, detail.server.maxPlayers, W, H) : null);
  const short = $derived(!!detail && detail.history.length < 3);
  const firstSeen = $derived(detail?.history.length ? Math.min(...detail.history.map((h) => h.t)) : null);
  // the highest and lowest count in the window, the count in force at its start included
  const counts = $derived.by(() => {
    if (!detail) return [];
    const start = countAt(detail.history, from);
    return [...(start === null ? [] : [start]), ...detail.history.filter((h) => h.t >= from).map((h) => h.players)];
  });
  const hoverAt = $derived(hover === null ? null : from + hover * (now - from));
  const hoverCount = $derived(hoverAt === null || !detail ? null : countAt(detail.history, hoverAt));
  const clock = (t: number) => new Date(t).toLocaleString(undefined, hours > 24 ? { weekday: "short", hour: "2-digit", minute: "2-digit" } : { hour: "2-digit", minute: "2-digit" });
  function onmove(e: PointerEvent) {
    const r = (e.currentTarget as SVGElement).getBoundingClientRect();
    hover = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
  }

  const s = $derived(detail?.server ?? summary);
  const ping = $derived(pings.get(id));
  // the count the server gave when asked from here, over zatlas.app's
  const asked = $derived(liveCounts.get(id));
  const players = $derived(asked?.players ?? s?.players ?? 0);
  const max = $derived(asked?.max ?? s?.maxPlayers ?? 0);
  $effect(() => { if (s) pings.measure([s]); });
  const fav = $derived(favourites.has(id));
  const local = $derived(live.now?.dayzVersion ?? null);
  const todo = $derived(detail && states ? detail.mods.filter((m) => { const st = states!.get(m.id); return st?.onWorkshop !== false && (!st?.installed || st.outdated); }) : []);
  const todoSize = $derived(todo.reduce((n, m) => n + (states?.get(m.id)?.size ?? 0), 0));
  const address = $derived(s ? `${s.ip}:${s.gamePort}` : id);

  async function copyInvite() {
    try { await navigator.clipboard.writeText(inviteLink(id)); invited = true; setTimeout(() => (invited = false), 2000); } catch { /* no clipboard */ }
  }

  async function copy() {
    try { await navigator.clipboard.writeText(address); copied = true; setTimeout(() => (copied = false), 1500); } catch { /* no clipboard */ }
  }

  function cleanupHistory() {
    return {
      historical: history.serverMods(id),
      protected: history.protectedMods(id),
    };
  }

  async function prepareCleanup() {
    loadingCleanup = true;
    cleanupPlan = null;
    cleanupError = "";
    cleanupResult = null;
    try {
      await dzsaHistory.refresh();
      const known = cleanupHistory();
      cleanupPlan = await api.serverCleanupPlan(id, known.historical, known.protected);
    } catch (e) {
      cleanupError = message(e);
    } finally {
      loadingCleanup = false;
    }
  }

  async function cleanServerMods() {
    if (!cleanupPlan) return;
    cleaning = true;
    cleanupError = "";
    try {
      const known = cleanupHistory();
      const result = await api.cleanupServerMods(id, known.historical, known.protected);
      const verifiedUnsubscribed = [
        ...result.removed.map((item) => item.id),
        ...result.failed.filter((item) => !item.steamSubscribed).map((item) => item.id),
      ];
      workshopOverrides.markUnsubscribed(verifiedUnsubscribed);
      if (result.failed.every((item) => !item.steamSubscribed)) history.markCleaned(id);
      cleanupResult = result;
      cleanupPlan = null;
      if (detail?.mods.length) {
        try {
          const current = await api.modStates(detail.mods.map((m) => m.id));
          states = new Map(current.map((m) => [m.id, { ...m, subscribed: m.subscribed && !workshopOverrides.isUnsubscribed(m.id) }]));
        } catch { /* the cleanup succeeded; the panel can refresh its mod states next time */ }
      }
    } catch (e) {
      cleanupError = message(e);
    } finally {
      cleaning = false;
    }
  }
</script>

<aside class="panel">
  <header>
    <h2>{s?.name ?? id}</h2>
    <button type="button" class="x" aria-label={t("Close")} onclick={onclose}>✕</button>
  </header>

  {#if error}
    <p class="danger">{error}</p>
  {:else if s}
    <p class="count">
      {#if s.queryPort}
        {#key liveCounts.refreshed(id)}
          <button type="button" class="recount" class:none={asked === null} class:busy={liveCounts.busy(id)} class:flash={liveCounts.refreshed(id) > 0}
            title={asked === null ? "No answer, so this is zatlas.app's count. Press to ask again" : "Press to ask the server for its count now"}
            onclick={() => liveCounts.refresh(s)}><b>{players}</b> / {max} {t("players")}<span class="again" aria-hidden="true">↻</span></button>
        {/key}
      {:else}<b>{players}</b> / {max} players{/if}{#if s.queue > 0}<span class="warn">{` · ${t("Queue {count}", { count: s.queue })}`}</span>{/if}</p>
    {#if s.farm}<p class="fake">{FAKE_NOTE}</p>{/if}
    {#if s.doubt.length}
      <div class="doubts">
        <p><b>{t("The player count may be made up:")}</b></p>
        <ul>{#each s.doubt as d (d)}<li>{DOUBT[d] ?? d}</li>{/each}</ul>
        <p class="note">{t("Counts are what the server reports about itself. These signals are first hints, not proof, and the server stays listed.")}</p>
      </div>
    {/if}
    <div class="buttons">
      <Button primary disabled={cleaning} onclick={() => joining.open(id, s.name)}>{t("Join")}</Button>
      <Button aria-pressed={fav} onclick={() => favourites.toggle({ id, name: s.name })}>{fav ? t("★ Favourite") : t("☆ Favourite")}</Button>
      <Button onclick={copyInvite} title={t("A link for Discord or a friend: it opens this server in Zatlas")}>{invited ? t("Invite link copied") : t("Copy invite link")}</Button>
      <Button onclick={() => openUrl(`https://zatlas.app/servers?s=${encodeURIComponent(id)}`)}>{t("On zatlas.app ↗")}</Button>
      {#if detail && (detail.mods.length || history.serverMods(id).length )}
        <Button loading={loadingCleanup} disabled={loadingCleanup || cleaning} onclick={prepareCleanup}>{t("Clean server mods")}</Button>
      {/if}
    </div>

    {#if cleanupError}<p class="danger">{cleanupError}</p>{/if}
    {#if cleanupPlan}
      <section class="cleanup">
        <h3 class="plate">{t("Clean mods for {server}", { server: cleanupPlan.serverName })}</h3>
        {#if cleanupPlan.removable.length}
          <p>
            {t("Unsubscribe from {count} mods", { count: cleanupPlan.removable.length })}
            {#if cleanupPlan.removable.some((m) => m.size > 0)}
              ({bytes(cleanupPlan.removable.reduce((size, m) => size + m.size, 0))} on disk)
            {/if}.
            {t("Zatlas removes and verifies the Workshop folders after Steam confirms unsubscribe and DayZ/BattlEye are closed.")}
          </p>
        {:else}
          <p>{t("No subscribed mods unique to this server were found. Nothing will be unsubscribed.")}</p>
        {/if}
        {#if cleanupPlan.shared.length}
          <p class="note">
            {t(cleanupPlan.shared.length === 1 ? "1 shared mod is also used by other servers found in Zatlas or DZSA history and will be kept." : "{count} shared mods are also used by other servers found in Zatlas or DZSA history and will be kept.", { count: cleanupPlan.shared.length })}
          </p>
        {/if}
        {#if cleanupPlan.notSubscribed}
          <p class="note">{t("{count} server entries are not subscribed on this PC and will be ignored.", { count: cleanupPlan.notSubscribed })}</p>
        {/if}
        <p class="warn">
          {t("Protection covers other servers found in Zatlas' join history and DZSA's recent joins and favourites. Servers absent from both histories, or played through other launchers, may still use these mods.")}
        </p>
        {#if cleanupPlan.removable.length && live.now?.dayzStarted}
          <p class="warn">{t("Close DayZ and BattlEye before Zatlas removes the files.")}</p>
        {/if}
        <div class="buttons">
          <Button small disabled={cleaning} onclick={() => (cleanupPlan = null)}>{t("Cancel")}</Button>
          <Button
            small
            primary
            loading={cleaning}
            disabled={cleaning || !!(cleanupPlan.removable.length && live.now?.dayzStarted)}
            onclick={cleanServerMods}
          >
            {cleanupPlan.removable.length ? (live.now?.dayzStarted ? t("Close DayZ first") : t("Unsubscribe and clean")) : t("Finish")}
          </Button>
        </div>
      </section>
    {/if}
    {#if cleanupResult}
      <section class="cleanup result">
        <p>
          {#if cleanupResult.removed.length}
            {t("{count} Workshop folders removed and verified.", { count: cleanupResult.removed.length })}
          {:else if cleanupResult.failed.length}
            {t("No Workshop folders were fully verified as removed. {count} items need attention.", { count: cleanupResult.failed.length })}
          {:else}
            {t("No subscriptions needed to be removed for this server.")}
          {/if}
        </p>
        {#if cleanupResult.keptShared.length}
          <p class="note">{t("{count} shared mods were kept. They will no longer be protected by this server during future cleanups.", { count: cleanupResult.keptShared.length })}</p>
        {/if}
        {#if cleanupResult.failed.length}
          <p class="warn">{t("Some mods could not be fully removed:")}</p>
          <ul>{#each cleanupResult.failed as item (item.id)}<li>{item.name}: {item.error}</li>{/each}</ul>
        {/if}
        {#if cleanupResult.verification.length}
          <p class="note">{t("Deletion evidence by Workshop ID:")}</p>
          <ul>
            {#each cleanupResult.verification as item (item.id)}
              <li>
                <b>{item.name}</b> · <code>{item.id}</code> · {t(item.status)}
                <p class="note">
                  {t("Steam subscribed: {state}", { state: item.steamSubscribed === null ? t("Not verified") : item.steamSubscribed ? t("Yes") : t("No") })}
                  · {t("Download active: {state}", { state: item.steamDownloading === null ? t("Not verified") : item.steamDownloading ? t("Yes") : t("No") })}
                  · {t("Folder exists: {state}", { state: item.folderExists ? t("Yes") : t("No") })}
                </p>
                <p class="note">{item.detail}</p>
                <code>{item.path}</code>
              </li>
            {/each}
          </ul>
        {/if}
        <div class="buttons"><Button small onclick={() => (cleanupResult = null)}>{t("Dismiss")}</Button></div>
      </section>
    {/if}

    <dl>
      <dt>{t("Address")}</dt><dd><code>{address}</code> <button type="button" class="link" onclick={copy}>{copied ? t("Copied") : t("Copy")}</button></dd>
      <dt>{t("Ping")}</dt>
      <dd>
        {#if ping === undefined}<span class="note">{t("Measuring…")}</span>
        {:else}
          {#key pings.refreshed(id)}
            <button type="button" class="ping {ping === null ? 'none' : pingTone(ping)}" class:busy={pings.busy(id)} class:flash={pings.refreshed(id) > 0}
              title={t("Press to ping again")} onclick={() => pings.measure([s], true)}>{ping === null ? t("No answer") : `${ping} ms`}</button>
          {/key}
          <span class="note">{t("from this PC")}</span>
        {/if}
      </dd>
      <dt>{t("Map")}</dt><dd>{mapName(s.map)}</dd>
      <dt>{t("Version")}</dt>
      <dd>{s.version}{#if !sameVersion(s.version, local)}<span class="warn">{` · this PC has ${local}`}</span>{/if}</dd>
      <dt>{t("View")}</dt><dd>{s.firstPerson ? t("First person only") : t("First and third person")}</dd>
      {#if s.gameTime}<dt>{t("Time")}</dt><dd>{s.gameTime}{s.dayAccel ? ` · days ×${s.dayAccel}, nights ×${s.nightAccel}` : ""}</dd>{/if}
      <dt>BattlEye</dt><dd>{s.battleye ? t("On") : t("Off")}</dd>
      {#if s.password != null}<dt>Password</dt><dd>{s.password ? t("Needed to join") : t("None")}</dd>{/if}
    </dl>

    {#if detail?.server.description}
      <h3 class="plate">{t("About")}</h3>
      <p class="about">{#each linkify(detail.server.description) as part, i (i)}{#if part.url}<button type="button" class="link" title={part.url} onclick={() => api.openLink(part.url!)}>{part.text}</button>{:else}{part.text}{/if}{/each}</p>
    {/if}

    <h3 class="plate">{t("Players over time (claimed)")}</h3>
    <div class="range" role="group" aria-label={t("Players over time")}>
      <button type="button" aria-pressed={hours === 24} onclick={() => (hours = 24)}>{t("24 hours")}</button>
      <button type="button" aria-pressed={hours === 168} onclick={() => (hours = 168)}>{t("7 days")}</button>
      {#if counts.length}<span class="note">{t("Peak {peak} · low {low}", { peak: Math.max(...counts), low: Math.min(...counts) })}</span>{/if}
    </div>
    {#if line?.line}
      <svg class="chart" viewBox="0 0 {W} {H + 16}" role="img" aria-label={`Players claimed by ${s.name} over the last ${hours} hours`}
        onpointermove={onmove} onpointerleave={() => (hover = null)}>
        <line x1="0" y1="0" x2={W} y2="0" class="grid" />
        <line x1="0" y1={H} x2={W} y2={H} class="grid" />
        <path d={line.area} class="area" />
        <path d={line.line} class="line" />
        {#if hover !== null}<line x1={hover * W} y1="0" x2={hover * W} y2={H} class="cursor" />{/if}
        <text x="0" y={H + 13} class="axis">{t("{hours} hours ago", { hours })}</text>
        <text x={W} y={H + 13} class="axis" text-anchor="end">{t("now")}</text>
        <text x={W} y="11" class="axis" text-anchor="end">{t("{count} slots", { count: s.maxPlayers })}</text>
      </svg>
      <p class="note readout">{hoverAt !== null && hoverCount !== null ? t("{count} players at {time}", { count: hoverCount, time: clock(hoverAt) }) : " "}</p>
    {:else if !detail}
      <p class="note">{t("Loading…")}</p>
    {/if}
    {#if short}<p class="note">Too little history yet: the count is followed from when Zatlas first saw the server.</p>
    {:else if firstSeen && firstSeen > from + 3_600_000}<p class="note">{`Followed since ${new Date(firstSeen).toLocaleDateString(undefined, { day: "numeric", month: "short" })}, when Zatlas first saw the server.`}</p>{/if}

    {#if s.modded}
      <h3 class="plate">{detail ? `Mods (${detail.mods.length})` : "Mods"}</h3>
      {#if !detail}
        <p class="note">{t("Loading the mod list…")}</p>
      {:else if !detail.mods.length}
        <p class="note">The server doesn't list its mods.</p>
      {:else}
        {#if !modListVerified}
          <p class="warn">{t("The live server mod list could not be verified. The catalogue list may be incomplete; joining will be blocked until DZSA responds.")} {modListError}</p>
        {:else}
          <p class="note">
            {#if !states}{t("Checking which you have…")}
            {:else if !todo.length}{t("You have all listed mods on disk; Zatlas will verify their contents before launch.")}
            {:else}{`${todo.length} to download${todoSize ? ` (${bytes(todoSize)})` : ""}; Join checks every live server mod through Steam.`}{/if}
          </p>
        {/if}
        <ul class="mods">
          {#each detail.mods as m (m.id)}
            {@const st = states?.get(m.id)}
            <li>
              <button type="button" class="link" onclick={() => openUrl(`https://steamcommunity.com/sharedfiles/filedetails/?id=${m.id}`)}>{m.name}</button>
              {#if st && !st.onWorkshop}
                <span class="tag" title={t("Gone or private on the Workshop, often a server-side mod. A join skips it.")}>{t("Not on Workshop")}</span>
              {:else if st && !st.subscribed && st.installed}
                <span class="tag old">{t("Unsubscribed · files still on disk")}</span>
              {:else if st && !st.subscribed && !st.installed}
                <span class="tag">{workshopOverrides.isUnsubscribed(m.id) ? t("Removed · folder absent") : t("Not subscribed · folder absent")}</span>
              {:else if st}
                <span class="tag" class:have={st.installed && !st.outdated} class:old={st.outdated}>
                  {st.installed ? (st.outdated ? t("Update") : t("Have")) : st.size ? bytes(st.size) : t("Get")}
                </span>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  {/if}
</aside>

<style>
  .panel { background: var(--panel); box-shadow: inset 1px 0 0 var(--line); padding: var(--s-5); overflow: auto; display: flex; flex-direction: column; gap: var(--s-4); min-height: 0; }
  /* a long mod list scrolls the panel; nothing in it shrinks (the chart would go to 0 px) */
  .panel > * { flex-shrink: 0; }
  header { display: flex; gap: var(--s-3); align-items: start; justify-content: space-between; }
  h2 { margin: 0; font: 800 var(--t-section)/1.25 var(--f-text); overflow-wrap: anywhere; }
  .x { flex: none; border: 0; background: var(--inset); box-shadow: inset 0 0 0 1px var(--line); padding: var(--s-3) var(--s-4); cursor: pointer; font-weight: 700; }
  .x:hover { background: var(--plate); }
  .count { margin: 0; font-size: var(--t-lead); font-variant-numeric: tabular-nums; }
  .fake { margin: 0; color: var(--danger); font-size: var(--t-body-small); }
  .doubts { color: var(--warn); font-size: var(--t-body-small); display: grid; gap: var(--s-2); }
  .doubts p, .doubts ul { margin: 0; }
  .doubts ul { padding-left: 18px; }
  .buttons { display: flex; flex-wrap: wrap; gap: var(--s-3); }
  .cleanup { display: grid; gap: var(--s-3); padding: var(--s-4); background: var(--inset); border-radius: var(--r-small); }
  .cleanup h3, .cleanup p, .cleanup ul { margin: 0; }
  .cleanup ul { padding-left: 18px; font-size: var(--t-body-small); }
  .cleanup .buttons { justify-content: flex-end; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: var(--s-2) var(--s-5); margin: 0; font-size: var(--t-body-small); }
  dt { color: var(--muted); }
  dd { margin: 0; overflow-wrap: anywhere; }
  code { font: var(--t-code) var(--f-mono); }
  .link { border: 0; background: none; padding: 0; color: var(--amber); cursor: pointer; text-align: left; font-size: inherit; }
  .link:hover { text-decoration: underline; }
  h3.plate { font-size: var(--t-label); margin-top: var(--s-3); }
  .about { margin: 0; white-space: pre-line; overflow-wrap: anywhere; font-size: var(--t-body-small); }
  .about .link { display: inline; }
  .range { display: flex; gap: var(--s-2); align-items: center; }
  .range button { border: 0; background: var(--inset); color: var(--muted); box-shadow: inset 0 0 0 1px var(--line); padding: var(--s-2) var(--s-4); cursor: pointer; font: 700 var(--t-button-small)/1.4 var(--f-text); }
  .range button[aria-pressed="true"] { background: var(--amber); color: var(--amber-ink); box-shadow: none; }
  .range button:focus-visible { outline: 2px solid var(--amber); outline-offset: 2px; }
  .range .note { margin-left: auto; font-variant-numeric: tabular-nums; }
  .chart { width: 100%; height: auto; display: block; background: var(--inset); cursor: crosshair; }
  .grid { stroke: var(--line); stroke-width: 1; }
  .area { fill: var(--amber); opacity: .18; }
  .line { fill: none; stroke: var(--amber); stroke-width: 1.5; vector-effect: non-scaling-stroke; }
  .cursor { stroke: var(--ink); stroke-width: 1; opacity: .5; vector-effect: non-scaling-stroke; }
  .axis { fill: var(--muted); font-size: 10px; }
  .readout { margin: calc(-1 * var(--s-3)) 0 0; min-height: 1.4em; font-variant-numeric: tabular-nums; }
  .mods { list-style: none; margin: 0; padding: 0; font-size: var(--t-body-small); }
  .mods li { display: flex; justify-content: space-between; gap: var(--s-3); padding: var(--s-2) 0; border-bottom: 1px solid var(--line); }
  .mods .link { color: var(--ink); overflow-wrap: anywhere; }
  .tag { flex: none; padding: 0 var(--s-3); border-radius: var(--r-small); background: var(--inset); color: var(--muted); font-size: var(--t-label); font-weight: 700; }
  .tag.have { color: var(--ok); }
  .tag.old { color: var(--warn); }
</style>
