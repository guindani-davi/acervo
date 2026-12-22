import { DAISY_THEMES, type DaisyTheme, type ThemeColorScheme } from './daisy-themes';

/** `auto` segue o claro/escuro do sistema; `fixed` usa sempre o mesmo tema. */
export enum ThemeMode {
  AUTO = 'auto',
  FIXED = 'fixed',
}

/** Aparência escolhida em Configurações › Aparência (guardada neste computador). */
export interface Appearance {
  readonly mode: ThemeMode;
  /** Tema do modo automático quando o sistema está claro. */
  readonly lightTheme: string;
  /** Tema do modo automático quando o sistema está escuro. */
  readonly darkTheme: string;
  /** Tema do modo fixo. */
  readonly fixedTheme: string;
}

export const DEFAULT_APPEARANCE: Appearance = {
  mode: ThemeMode.AUTO,
  lightTheme: 'light',
  darkTheme: 'dark',
  fixedTheme: 'light',
};

export function findDaisyTheme(name: string): DaisyTheme | undefined {
  return DAISY_THEMES.find((theme) => theme.name === name);
}

/** O tema em uso, dado o esquema do sistema. */
export function resolveTheme(appearance: Appearance, system: ThemeColorScheme): string {
  if (appearance.mode === ThemeMode.FIXED) return appearance.fixedTheme;
  return system === 'dark' ? appearance.darkTheme : appearance.lightTheme;
}
