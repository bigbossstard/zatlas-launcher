/** Read-only mirror of DZSA's personal server associations, used to protect shared mods. */
import { api, type DzsaHistory as DzsaHistoryData } from "./api";
import { history } from "./history.svelte";

const EMPTY: DzsaHistoryData = { installed: false, servers: [], recentCount: 0, favoriteCount: 0 };

class DzsaHistory {
  data = $state.raw<DzsaHistoryData>(EMPTY);
  loading = $state(false);
  private pending: Promise<void> | null = null;

  refresh(): Promise<void> {
    if (this.pending) return this.pending;
    this.loading = true;
    this.pending = api.dzsaHistory()
      .then((data) => { this.data = data; history.importDzsa(data.servers); })
      .catch(() => { this.data = EMPTY; })
      .finally(() => { this.loading = false; this.pending = null; });
    return this.pending;
  }

  /** IDs previously requested by DZSA for this server, including mods later removed from its current list. */
  serverMods(id: string): number[] {
    return [...new Set(this.data.servers.filter((server) => server.id === id).flatMap((server) => server.mods))];
  }

  /** Mods referenced by other servers found in DZSA's recent-join list or favourites. */
  protectedMods(exceptServer: string): number[] {
    return [...new Set(this.data.servers.filter((server) => server.id !== exceptServer).flatMap((server) => server.mods))];
  }
}

export const dzsaHistory = new DzsaHistory();
