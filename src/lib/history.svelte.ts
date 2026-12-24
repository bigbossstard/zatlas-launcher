/** The servers joined from the app and their mods, newest first: the Mods tab says which servers use a mod, and when it
    was last used. Kept in this app's local storage. */
const KEY = "zatlas.joins";
const MAX = 100;

export interface Joined { id: string; name: string; at: number; mods: number[]; cleaned?: boolean; source?: "zatlas" | "dzsa" }

class History {
  list = $state.raw<Joined[]>(read());

  add(id: string, name: string, mods: number[]) {
    const at = Math.floor(Date.now() / 1000);
    this.list = [{ id, name, at, mods }, ...this.list.filter((j) => j.id !== id)].slice(0, MAX);
    try { localStorage.setItem(KEY, JSON.stringify(this.list)); } catch { /* kept for this session only */ }
  }

  /** Persist DZSA's personal server associations so they remain protected after DZSA rotates its recent-join list. */
  importDzsa(servers: { id: string; name: string; at: number; mods: number[] }[]) {
    const current = new Map(this.list.map((entry) => [entry.id, entry]));
    for (const imported of servers) {
      const previous = current.get(imported.id);
      const newerVisit = imported.at > (previous?.at ?? 0);
      current.set(imported.id, {
        id: imported.id,
        name: imported.name,
        at: Math.max(imported.at, previous?.at ?? 0),
        mods: [...new Set([...(previous?.mods ?? []), ...imported.mods])],
        cleaned: previous?.cleaned === true && !newerVisit,
        source: "dzsa",
      });
    }
    this.list = [...current.values()].sort((a, b) => b.at - a.at).slice(0, MAX);
    try { localStorage.setItem(KEY, JSON.stringify(this.list)); } catch { /* kept for this session only */ }
  }

  /** Servers whose mods have not been cleaned, newest first. */
  using(mod: number): Joined[] {
    return this.list.filter((j) => !j.cleaned && j.mods.includes(mod));
  }

  /** All known server associations for a mod, including servers whose cleanup was already requested. */
  lastUsed(mod: number): number {
    return this.list.reduce((latest, j) => j.mods.includes(mod) ? Math.max(latest, j.at) : latest, 0);
  }

  /** The last known mod list for a server, including one whose cleanup was already requested. */
  serverMods(id: string): number[] {
    return this.list.find((j) => j.id === id)?.mods ?? [];
  }

  /** Mods referenced by other servers whose mods have not been cleaned. */
  protectedMods(exceptServer: string): number[] {
    return [...new Set(this.list
      .filter((j) => j.id !== exceptServer && !j.cleaned)
      .flatMap((j) => j.mods))];
  }

  /** A cleaned server no longer protects shared mods during a later cleanup. */
  markCleaned(id: string) {
    this.list = this.list.map((j) => j.id === id ? { ...j, cleaned: true } : j);
    try { localStorage.setItem(KEY, JSON.stringify(this.list)); } catch { /* kept for this session only */ }
  }
}

function read(): Joined[] {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) || "[]");
    return Array.isArray(raw)
      ? raw
          .filter((j) => typeof j?.id === "string" && typeof j?.name === "string" && typeof j?.at === "number" && Array.isArray(j?.mods))
          .slice(0, MAX)
          .map((j) => ({
            ...j,
            mods: j.mods.filter((id: unknown) => typeof id === "number" && Number.isSafeInteger(id) && id >= 0),
            cleaned: j.cleaned === true,
          }))
      : [];
  } catch { return []; }
}

export const history = new History();
