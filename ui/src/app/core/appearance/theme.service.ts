import { computed, DestroyRef, effect, inject, Service, signal } from '@angular/core';
import {
  type Appearance,
  DEFAULT_APPEARANCE,
  findDaisyTheme,
  resolveTheme,
  ThemeMode,
} from './appearance';

/** Chave do armazenamento local; o script de `index.html` lê a mesma para abrir sem piscar. */
export const APPEARANCE_STORAGE_KEY = 'acervo.appearance';

/** Tema em uso (Configurações › Aparência), guardado neste computador. */
@Service()
export class ThemeService {
  private readonly media = globalThis.matchMedia?.('(prefers-color-scheme: dark)');
  private readonly systemDark = signal(this.media?.matches ?? false);

  public readonly appearance = signal<Appearance>(readStored() ?? DEFAULT_APPEARANCE);
  public readonly activeTheme = computed(() =>
    resolveTheme(this.appearance(), this.systemDark() ? 'dark' : 'light'),
  );

  public constructor() {
    const listener = (event: MediaQueryListEvent): void => this.systemDark.set(event.matches);
    this.media?.addEventListener('change', listener);
    inject(DestroyRef).onDestroy(() => this.media?.removeEventListener('change', listener));

    effect(() => {
      document.documentElement.dataset['theme'] = this.activeTheme();
    });
  }

  public save(next: Appearance): void {
    const normalized = normalize(next);
    this.appearance.set(normalized);
    try {
      localStorage.setItem(APPEARANCE_STORAGE_KEY, JSON.stringify(normalized));
    } catch {
      // Sem armazenamento, o tema vale só até fechar a janela.
    }
  }
}

function normalize(appearance: Appearance): Appearance {
  const known = (name: string, fallback: string) => (findDaisyTheme(name) ? name : fallback);
  return {
    mode: appearance.mode === ThemeMode.FIXED ? ThemeMode.FIXED : ThemeMode.AUTO,
    lightTheme: known(appearance.lightTheme, DEFAULT_APPEARANCE.lightTheme),
    darkTheme: known(appearance.darkTheme, DEFAULT_APPEARANCE.darkTheme),
    fixedTheme: known(appearance.fixedTheme, DEFAULT_APPEARANCE.fixedTheme),
  };
}

function readStored(): Appearance | null {
  try {
    const raw = localStorage.getItem(APPEARANCE_STORAGE_KEY);
    return raw ? normalize(JSON.parse(raw) as Appearance) : null;
  } catch {
    return null;
  }
}
