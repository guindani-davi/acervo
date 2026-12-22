import { formatRelative } from './relative-time';

describe('formatRelative', () => {
  const now = Date.UTC(2026, 11, 22, 12);

  it('arredonda para baixo em minutos, horas e dias', () => {
    expect(formatRelative(now - 20_000, now)).toBe('agora');
    expect(formatRelative(now - 3.5 * 60_000, now)).toBe('há 3 min');
    expect(formatRelative(now - 2 * 3_600_000, now)).toBe('há 2 h');
    expect(formatRelative(now - 26 * 3_600_000, now)).toBe('há 1 dia');
    expect(formatRelative(now - 4 * 86_400_000, now)).toBe('há 4 dias');
  });

  it('trata horário no futuro como agora', () => {
    expect(formatRelative(now + 5_000, now)).toBe('agora');
  });
});
