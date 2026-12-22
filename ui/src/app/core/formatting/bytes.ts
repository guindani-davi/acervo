const UNITS = ['B', 'KB', 'MB', 'GB', 'TB'] as const;

/** `1099511627776` → `1 TB`; `999653171200` → `931 GB`. Base 1024, como o Windows. */
export function formatBytes(bytes: number): string {
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit === 0 || value >= 100 ? 0 : 1;
  const number = new Intl.NumberFormat('pt-BR', {
    maximumFractionDigits: digits,
  }).format(value);
  return `${number} ${UNITS[unit]}`;
}
