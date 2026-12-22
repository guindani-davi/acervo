/**
 * Cor de cada conta na barra do acervo e no marcador do card, pela ordem da lista. Passos do
 * texto do tema: a cor fica no conteúdo (o espaço de cada conta), não nos controles.
 */
export const ACCOUNT_SWATCHES = [
  'bg-base-content/80',
  'bg-base-content/55',
  'bg-base-content/35',
  'bg-base-content/20',
] as const;

export function swatchFor(index: number): string {
  return ACCOUNT_SWATCHES[index % ACCOUNT_SWATCHES.length] ?? ACCOUNT_SWATCHES[0];
}
