/** Local confirmation that Steam reported an item unsubscribed through Zatlas. */
const KEY = "zatlas.workshopUnsubscribed";

class WorkshopOverrides {
  ids = $state.raw<number[]>(read());

  isUnsubscribed(id: number): boolean {
    return this.ids.includes(id);
  }

  markUnsubscribed(ids: number[]) {
    this.ids = [...new Set([...this.ids, ...ids])];
    this.persist();
  }

  clear(ids: number[]) {
    const remove = new Set(ids);
    this.ids = this.ids.filter((id) => !remove.has(id));
    this.persist();
  }

  private persist() {
    try { localStorage.setItem(KEY, JSON.stringify(this.ids)); } catch { /* retained for this session */ }
  }
}

function read(): number[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(KEY) || "[]");
    return Array.isArray(value)
      ? [...new Set(value.filter((id): id is number => typeof id === "number" && Number.isSafeInteger(id) && id > 0))]
      : [];
  } catch { return []; }
}

export const workshopOverrides = new WorkshopOverrides();
