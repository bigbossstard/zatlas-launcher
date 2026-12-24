/** Small, file-based UI localization. English source strings are the fallback for untranslated text. */
import en from "./locales/en.json";
import ru from "./locales/ru.json";

export type Locale = "en" | "ru";
const catalogs: Record<Locale, Record<string, string>> = { en, ru };
const STORAGE_KEY = "zatlas.locale";

function systemLocale(): Locale {
  return typeof navigator !== "undefined" && navigator.language.toLowerCase().startsWith("ru") ? "ru" : "en";
}

function initialLocale(): Locale {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved === "en" || saved === "ru") return saved;
  } catch { /* use the system language */ }
  return systemLocale();
}

export const i18n = $state<{ locale: Locale }>({ locale: initialLocale() });
export const languages: { value: Locale; label: string }[] = [
  { value: "en", label: "English" },
  { value: "ru", label: "Русский" },
];

export function setLocale(locale: Locale) {
  i18n.locale = locale;
  try { localStorage.setItem(STORAGE_KEY, locale); } catch { /* language applies for this session */ }
}

export function t(key: string, values?: Record<string, string | number>): string {
  let result = catalogs[i18n.locale][key] ?? key;
  if (values) {
    result = result.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, name: string) =>
      Object.hasOwn(values, name) ? String(values[name]) : match
    );
  }
  return result;
}
