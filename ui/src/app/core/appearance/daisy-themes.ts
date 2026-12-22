// Gerado por scripts/generate-daisy-themes.mjs a partir do daisyui. Não editar à mão.

/** Esquema de cor de um tema do DaisyUI. */
export type ThemeColorScheme = 'light' | 'dark';

/** Um tema do DaisyUI, na ordem da documentação. */
export interface DaisyTheme {
  readonly name: string;
  readonly colorScheme: ThemeColorScheme;
}

export const DAISY_THEMES: readonly DaisyTheme[] = [
  { name: 'light', colorScheme: 'light' },
  { name: 'dark', colorScheme: 'dark' },
  { name: 'cupcake', colorScheme: 'light' },
  { name: 'bumblebee', colorScheme: 'light' },
  { name: 'emerald', colorScheme: 'light' },
  { name: 'corporate', colorScheme: 'light' },
  { name: 'synthwave', colorScheme: 'dark' },
  { name: 'retro', colorScheme: 'light' },
  { name: 'cyberpunk', colorScheme: 'light' },
  { name: 'valentine', colorScheme: 'light' },
  { name: 'halloween', colorScheme: 'dark' },
  { name: 'garden', colorScheme: 'light' },
  { name: 'forest', colorScheme: 'dark' },
  { name: 'aqua', colorScheme: 'dark' },
  { name: 'lofi', colorScheme: 'light' },
  { name: 'pastel', colorScheme: 'light' },
  { name: 'fantasy', colorScheme: 'light' },
  { name: 'wireframe', colorScheme: 'light' },
  { name: 'black', colorScheme: 'dark' },
  { name: 'luxury', colorScheme: 'dark' },
  { name: 'dracula', colorScheme: 'dark' },
  { name: 'cmyk', colorScheme: 'light' },
  { name: 'autumn', colorScheme: 'light' },
  { name: 'business', colorScheme: 'dark' },
  { name: 'acid', colorScheme: 'light' },
  { name: 'lemonade', colorScheme: 'light' },
  { name: 'night', colorScheme: 'dark' },
  { name: 'coffee', colorScheme: 'dark' },
  { name: 'winter', colorScheme: 'light' },
  { name: 'dim', colorScheme: 'dark' },
  { name: 'nord', colorScheme: 'light' },
  { name: 'sunset', colorScheme: 'dark' },
  { name: 'caramellatte', colorScheme: 'light' },
  { name: 'abyss', colorScheme: 'dark' },
  { name: 'silk', colorScheme: 'light' },
];

export const DAISY_THEME_NAMES: readonly string[] = DAISY_THEMES.map((theme) => theme.name);
