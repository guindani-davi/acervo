// Gera ui/src/app/core/appearance/daisy-themes.ts a partir do DaisyUI instalado, para a tela
// Aparência oferecer todos os temas do pacote.
// Uso: npm run themes:generate (depois de atualizar o daisyui).
import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import themes from 'daisyui/theme/object.js';
import order from 'daisyui/functions/themeOrder.js';

const names = order.filter((name) => name in themes);
const lines = names.map(
  (name) => `  { name: '${name}', colorScheme: '${themes[name]['color-scheme']}' },`,
);

const content = `// Gerado por scripts/generate-daisy-themes.mjs a partir do daisyui. Não editar à mão.

/** Esquema de cor de um tema do DaisyUI. */
export type ThemeColorScheme = 'light' | 'dark';

/** Um tema do DaisyUI, na ordem da documentação. */
export interface DaisyTheme {
  readonly name: string;
  readonly colorScheme: ThemeColorScheme;
}

export const DAISY_THEMES: readonly DaisyTheme[] = [
${lines.join('\n')}
];

export const DAISY_THEME_NAMES: readonly string[] = DAISY_THEMES.map((theme) => theme.name);
`;

const target = fileURLToPath(
  new URL('../ui/src/app/core/appearance/daisy-themes.ts', import.meta.url),
);
writeFileSync(target, content);
console.log(`${names.length} temas em ${target}`);
