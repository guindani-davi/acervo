import { DEFAULT_APPEARANCE, resolveTheme, ThemeMode } from './appearance';
import { DAISY_THEMES } from './daisy-themes';

describe('resolveTheme', () => {
  it('no automático, segue o sistema', () => {
    expect(resolveTheme(DEFAULT_APPEARANCE, 'light')).toBe('light');
    expect(resolveTheme(DEFAULT_APPEARANCE, 'dark')).toBe('dark');
  });

  it('no fixo, ignora o sistema', () => {
    const fixed = { ...DEFAULT_APPEARANCE, mode: ThemeMode.FIXED, fixedTheme: 'nord' };
    expect(resolveTheme(fixed, 'dark')).toBe('nord');
  });
});

describe('DAISY_THEMES', () => {
  it('tem todos os temas do daisyui instalado (rode npm run themes:generate se falhar)', async () => {
    const module = (await import('daisyui/theme/object')) as {
      default: Record<string, unknown>;
    };
    const themes = module.default;
    expect(DAISY_THEMES.map((theme) => theme.name).sort()).toEqual(Object.keys(themes).sort());
  });
});
